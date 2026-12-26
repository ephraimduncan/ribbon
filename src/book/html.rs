//! Books in the wild are often malformed, so nothing here fails.

use crate::hash::FastMap;
use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

pub enum Token<'a> {
    Tag(Tag<'a>),
    Text(&'a str),
    /// The text of a CDATA section, which has no entities.
    Literal(&'a str),
}

#[derive(Clone)]
pub struct Tag<'a> {
    pub name: Cow<'a, str>,
    pub close: bool,
    pub empty: bool,
    pub at: usize,
    attrs: &'a str,
    pub body: &'a str,
}

impl<'a> Tag<'a> {
    /// The name with no prefix, as `mi` for `m:mi`.
    fn own_name(&self) -> &str {
        self.name.rsplit(':').next().unwrap_or_default()
    }

    pub fn attr_raw(&self, name: &str) -> Option<&'a str> {
        if self.attrs.is_empty() {
            return None;
        }
        let mut found = None;
        for_each_attr(self.attrs, |k, v| {
            if k.eq_ignore_ascii_case(name) {
                found = v;
            }
            found.is_none()
        });
        found
    }

    pub fn attr_cow(&self, name: &str) -> Option<Cow<'a, str>> {
        decode_attr(self.attr_raw(name)?)
    }

    pub fn attr(&self, name: &str) -> Option<String> {
        self.attr_cow(name).map(Cow::into_owned)
    }

    pub fn xlink(&self) -> Option<String> {
        let attrs = TagAttrs::parse(self.attrs);
        attrs.xlink_href.or(attrs.href).and_then(decode_attr).map(Cow::into_owned)
    }
}

/// The words of a book with their entities read as a browser reads them. The `;` can be missing, and 128 to 159 are characters of Windows.
pub fn decoded(raw: &str) -> Cow<'_, str> {
    decode(raw, true)
}

#[inline]
fn decode_attr(value: &str) -> Option<Cow<'_, str>> {
    Some(decode(value, false))
}

#[inline]
fn decode(raw: &str, in_text: bool) -> Cow<'_, str> {
    let bytes = raw.as_bytes();
    let Some(first) = find_byte(bytes, b'&') else { return Cow::Borrowed(raw) };
    let mut out = String::with_capacity(raw.len());
    let (mut done, mut next) = (0, Some(first));
    while let Some(at) = next {
        out.push_str(&raw[done..at]);
        let len = entity(&raw[at + 1..], in_text, &mut out);
        done = at + len.map_or(0, |len| len + 1);
        let from = done.max(at + 1);
        next = find_byte(&bytes[from..], b'&').map(|rel| from + rel);
    }
    out.push_str(&raw[done..]);
    Cow::Owned(out)
}

/// Writes what the entity after an `&` stands for, and gives its length.
fn entity(rest: &str, in_text: bool, out: &mut String) -> Option<usize> {
    if let Some(number) = rest.strip_prefix('#') {
        let (digits, radix) = number.strip_prefix(['x', 'X']).map_or((number, 10), |hex| (hex, 16));
        let after = digits.trim_start_matches(|c: char| c.is_digit(radix));
        let code = u32::from_str_radix(&digits[..digits.len() - after.len()], radix).ok()?;
        match char::from_u32(code)? {
            '\u{80}'..='\u{9f}' => out.push_str(&encoding_rs::WINDOWS_1252.decode_without_bom_handling(&[code as u8]).0),
            c if c >= ' ' || c.is_ascii_whitespace() => out.push(c),
            _ => return None,
        }
        return Some(rest.len() - after.strip_prefix(';').unwrap_or(after).len());
    }
    let after = rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric());
    let name = &rest[..rest.len() - after.len()];
    let named = |name: &str| html_escape::NAMED_ENTITIES.binary_search_by(|(known, _)| (*known).cmp(name.as_bytes())).ok().map(|at| html_escape::NAMED_ENTITIES[at].1);
    if after.starts_with(';')
        && let Some(text) = named(name)
    {
        out.push_str(text);
        return Some(name.len() + 1);
    }
    // In an address, `&copy=2` is a name and its value.
    if after.starts_with('=') {
        return None;
    }
    let shortest = if in_text { 2 } else { name.len().max(2) };
    let len = (shortest..=name.len().min(6)).rev().find(|len| BARE_ENTITIES.contains(&&name[..*len]))?;
    out.push_str(named(&name[..len])?);
    Some(len)
}

/// The entities that HTML also reads with no `;`.
const BARE_ENTITIES: [&str; 106] = [
    "AElig", "AMP", "Aacute", "Acirc", "Agrave", "Aring", "Atilde", "Auml", "COPY", "Ccedil", "ETH", "Eacute", "Ecirc", "Egrave", "Euml", "GT", "Iacute", "Icirc", "Igrave", "Iuml", "LT",
    "Ntilde", "Oacute", "Ocirc", "Ograve", "Oslash", "Otilde", "Ouml", "QUOT", "REG", "THORN", "Uacute", "Ucirc", "Ugrave", "Uuml", "Yacute", "aacute", "acirc", "acute", "aelig", "agrave", "amp",
    "aring", "atilde", "auml", "brvbar", "ccedil", "cedil", "cent", "copy", "curren", "deg", "divide", "eacute", "ecirc", "egrave", "eth", "euml", "frac12", "frac14", "frac34", "gt", "iacute",
    "icirc", "iexcl", "igrave", "iquest", "iuml", "laquo", "lt", "macr", "micro", "middot", "nbsp", "not", "ntilde", "oacute", "ocirc", "ograve", "ordf", "ordm", "oslash", "otilde", "ouml",
    "para", "plusmn", "pound", "quot", "raquo", "reg", "sect", "shy", "sup1", "sup2", "sup3", "szlig", "thorn", "times", "uacute", "ucirc", "ugrave", "uml", "uuml", "yacute", "yen", "yuml",
];

#[inline]
fn for_each_attr<'a>(attrs: &'a str, mut visit: impl FnMut(&'a str, Option<&'a str>) -> bool) {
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
        while i < len && !matches!(bytes[i], b'=' | b'/') && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key = &attrs[key_start..i];
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len || bytes[i] != b'=' {
            if !visit(key, None) {
                return;
            }
            continue;
        }
        i += 1;
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            if !visit(key, Some("")) {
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
        if !visit(key, Some(val)) {
            return;
        }
    }
}

#[derive(Default)]
struct TagAttrs<'a> {
    id: Option<&'a str>,
    name: Option<&'a str>,
    class: Option<&'a str>,
    style: Option<&'a str>,
    align: Option<&'a str>,
    href: Option<&'a str>,
    xlink_href: Option<&'a str>,
    filepos: Option<&'a str>,
    src: Option<&'a str>,
    recindex: Option<&'a str>,
    alt: Option<&'a str>,
    width: Option<&'a str>,
    height: Option<&'a str>,
    size: Option<&'a str>,
    kind: Option<&'a str>,
    value: Option<&'a str>,
    start: Option<&'a str>,
    hidden: bool,
}

impl<'a> TagAttrs<'a> {
    fn parse(attrs: &'a str) -> TagAttrs<'a> {
        let mut out = TagAttrs::default();
        if attrs.is_empty() {
            return out;
        }
        for_each_attr(attrs, |k, v| {
            out.hidden |= k.eq_ignore_ascii_case("hidden");
            let Some(v) = v else { return true };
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
                    } else if k.eq_ignore_ascii_case("type") && out.kind.is_none() {
                        out.kind = Some(v);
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
                    } else if k.eq_ignore_ascii_case("start") && out.start.is_none() {
                        out.start = Some(v);
                    }
                }
                6 if k.eq_ignore_ascii_case("height") && out.height.is_none() => out.height = Some(v),
                7 if k.eq_ignore_ascii_case("filepos") && out.filepos.is_none() => out.filepos = Some(v),
                8 if k.eq_ignore_ascii_case("recindex") && out.recindex.is_none() => out.recindex = Some(v),
                // A file chooses its own prefix for XLink.
                6.. if k.as_bytes()[k.len() - 5..].eq_ignore_ascii_case(b":href") && out.xlink_href.is_none() => out.xlink_href = Some(v),
                _ => {}
            }
            true
        });
        out
    }
}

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
    fb2: bool,
    /// What stands before the name of each tag of an XHTML page, such as `h:`.
    prefix: &'a str,
}

pub fn tokens(src: &str) -> Tokens<'_> {
    Tokens { src, at: 0, fb2: false, prefix: "" }
}

/// In a FictionBook, `style` is an inline element around words of the book, not a style sheet.
pub fn fb2_tokens(src: &str) -> Tokens<'_> {
    Tokens { src, at: 0, fb2: true, prefix: "" }
}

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
                if haystack[pos..pos + nlen].eq_ignore_ascii_case(needle) {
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
                return Some(Token::Literal(&body[..end]));
            }
            if bytes.len() >= 4 && bytes[1] == b'!' && bytes[2] == b'-' && bytes[3] == b'-' {
                self.at += rest.find("-->").map_or(rest.len(), |i| i + 3);
                continue;
            }
            let at = self.at;
            let mut end = tag_end(bytes);
            if bytes.len() >= 2 && matches!(bytes[1], b'!' | b'?') {
                if bytes.get(..9).is_some_and(|name| name.eq_ignore_ascii_case(b"<!doctype"))
                    && let Some(open) = find_byte(&bytes[..end], b'[')
                    && let Some(list) = declarations_end(&bytes[open + 1..])
                {
                    end = open + 1 + list;
                }
                self.at += end;
                continue;
            }
            self.at += end;
            let inner = rest[1..end].trim_end_matches('>');
            let close = inner.starts_with('/');
            let inner = inner.trim_start_matches('/');
            let inner_bytes = inner.as_bytes();
            let mut name_end = 0;
            while name_end < inner_bytes.len() && inner_bytes[name_end] != b'/' && !inner_bytes[name_end].is_ascii_whitespace() {
                name_end += 1;
            }
            let raw_name = &inner[..name_end];
            if let Some(prefix) = raw_name.strip_suffix("html").filter(|prefix| prefix.ends_with(':')) {
                self.prefix = prefix;
            }
            let raw_name = raw_name.strip_prefix(self.prefix).unwrap_or(raw_name);
            let name = if raw_name.bytes().any(|b| b.is_ascii_uppercase()) {
                Cow::Owned(raw_name.to_ascii_lowercase())
            } else {
                Cow::Borrowed(raw_name)
            };
            let attrs = &inner[name_end..];
            let empty = closes_itself(attrs);
            let mut body = "";
            if !close && !empty && (name == "script" || (name == "style" && !self.fb2)) {
                let needle = format!("</{}{name}", self.prefix).to_ascii_lowercase();
                let tail = src_bytes.get(self.at..).unwrap_or(&[]);
                let skip = find_ascii_ci(tail, needle.as_bytes()).unwrap_or(tail.len());
                body = &self.src[self.at..self.at + skip];
                self.at += skip;
            }
            return Some(Token::Tag(Tag { name, close, empty, at, attrs, body }));
        }
    }
}

/// Whether a tag ends in a slash of its own, and not in the slash of a value as in `<a href=http://x.org/>`.
fn closes_itself(attrs: &str) -> bool {
    let attrs = attrs.trim_end();
    if !attrs.ends_with('/') {
        return false;
    }
    let mut last = "";
    for_each_attr(attrs, |_, value| {
        last = value.unwrap_or_default();
        true
    });
    last.as_bytes().as_ptr_range().end != attrs.as_bytes().as_ptr_range().end
}

#[inline]
fn starts_markup(bytes: &[u8]) -> bool {
    matches!(bytes.get(1), Some(&b) if b.is_ascii_alphabetic() || matches!(b, b'/' | b'!' | b'?'))
}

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

/// Where a DOCTYPE ends if it has declarations of its own in brackets, counted from after the first bracket.
fn declarations_end(bytes: &[u8]) -> Option<usize> {
    let past = |from: usize, mark: &[u8]| bytes[from..].windows(mark.len()).position(|w| w == mark).map(|i| from + i + mark.len());
    let mut i = 0;
    loop {
        let rest = &bytes[i..];
        i = match rest.first()? {
            b']' => {
                let end = rest[1..].iter().position(|b| !b.is_ascii_whitespace())?;
                return (rest[1 + end] == b'>').then_some(i + end + 2);
            }
            b'<' if rest.starts_with(b"<!--") => past(i, b"-->")?,
            b'<' if rest.starts_with(b"<?") => past(i, b"?>")?,
            b'<' if !rest.starts_with(b"<!") => return None,
            quote @ (b'"' | b'\'') => i + 2 + find_byte(&rest[1..], *quote)?,
            _ => i + 1,
        };
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Heading(u8),
    Para,
    Quote,
    Break,
    Image,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub range: Range<usize>,
    pub italic: bool,
    pub bold: bool,
}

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
    pub struck: Vec<Range<usize>>,
    pub links: Vec<Link>,
    pub align: Align,
    pub paragraph: bool,
    pub small: bool,
    pub wide: bool,
    pub image: Option<String>,
    pub marker: usize,
    /// The number of lists around the list that holds this block.
    pub level: usize,
    pub hang: f32,
    pub spaced: bool,
    pub unindented: bool,
    /// Whether an item of a list, which has its marker on an earlier block, goes on in this one.
    pub continues: bool,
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

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Style {
    italic: Option<bool>,
    bold: Option<bool>,
    align: Option<Align>,
    upper: Option<bool>,
    size: Option<Size>,
    margin: Option<f32>,
    padding: Option<f32>,
    indent: Option<f32>,
    wide: Option<bool>,
    display: Option<Display>,
    float: Option<bool>,
    raised: Option<bool>,
    lowered: Option<bool>,
    above: Option<f32>,
    below: Option<f32>,
    height: Option<f32>,
    list: Option<Marker>,
    quotes: Option<bool>,
    struck: Option<bool>,
    space: Option<Space>,
    /// Whether the text is code, where a full stop can stand in a name.
    code: Option<bool>,
    inherit: u8,
}

/// What stays of the space in the text of a file.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Space {
    Words,
    Lines,
    All,
}

/// What stands before an item of a list.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Marker {
    None,
    Bullet,
    Number,
    Letter,
    Capital,
    Greek,
    Roman,
    RomanCapital,
}

/// The properties that a rule can take from the element around, against the rules before it.
const ITALIC: u8 = 1;
const BOLD: u8 = 2;
const ALIGN: u8 = 4;
const UPPER: u8 = 8;
const INDENT: u8 = 16;
const LIST: u8 = 32;
const QUOTES: u8 = 64;
const SPACE: u8 = 128;

/// What a rule or a `style` attribute declares, with the `!important` part of it on its own.
#[derive(Clone, Copy, Default)]
struct Declared {
    plain: Style,
    important: Style,
}

impl Declared {
    #[inline]
    fn over(self, later: Declared) -> Declared {
        Declared { plain: self.plain.over(later.plain), important: self.important.over(later.important) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Size {
    /// In the size of the `html` element.
    Root(f32),
    Times(f32),
    Fixed(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Display {
    Inherit,
    Inline,
    InlineBlock,
    Block,
    /// A block with the marker of a list item.
    Item,
    /// A block that floats at the start of a paragraph: a drop cap, or a note beside the text.
    Float,
    None,
}

impl Style {
    #[inline]
    fn over(self, later: Style) -> Style {
        let kept = |property: u8| later.inherit & property == 0;
        Style {
            italic: later.italic.or(self.italic.filter(|_| kept(ITALIC))),
            bold: later.bold.or(self.bold.filter(|_| kept(BOLD))),
            align: later.align.or(self.align.filter(|_| kept(ALIGN))),
            upper: later.upper.or(self.upper.filter(|_| kept(UPPER))),
            size: later.size.or(self.size),
            margin: later.margin.or(self.margin),
            padding: later.padding.or(self.padding),
            indent: later.indent.or(self.indent.filter(|_| kept(INDENT))),
            wide: later.wide.or(self.wide),
            display: later.display.or(self.display),
            float: later.float.or(self.float),
            raised: later.raised.or(self.raised),
            lowered: later.lowered.or(self.lowered),
            above: later.above.or(self.above),
            below: later.below.or(self.below),
            height: later.height.or(self.height),
            list: later.list.or(self.list.filter(|_| kept(LIST))),
            quotes: later.quotes.or(self.quotes.filter(|_| kept(QUOTES))),
            struck: later.struck.or(self.struck),
            space: later.space.or(self.space.filter(|_| kept(SPACE))),
            code: later.code.or(self.code),
            inherit: self.inherit | later.inherit,
        }
    }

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
            // A line through an element goes through all that stands in it.
            struck: outer.struck.filter(|struck| *struck).or(self.struck),
            ..outer.over(Style { inherit: 0, ..self })
        }
    }

    #[inline]
    fn scale(&self) -> f32 {
        match self.size {
            Some(Size::Root(scale) | Size::Times(scale) | Size::Fixed(scale)) => scale,
            None => 1.0,
        }
    }

    #[inline]
    fn inset(&self) -> f32 {
        self.margin.unwrap_or(0.0) + self.padding.unwrap_or(0.0) + self.indent.unwrap_or(0.0).min(0.0)
    }
}

#[derive(Clone, Default)]
pub struct Styles {
    kf8: bool,
    mobi7: bool,
    rules: Vec<Rule>,
    by_tag: FastMap<String, (Declared, Vec<usize>)>,
    by_class: FastMap<String, Vec<usize>>,
    by_id: FastMap<String, Vec<usize>>,
}

#[derive(Clone)]
struct Rule {
    steps: Vec<Step>,
    style: Declared,
    weight: (usize, usize, usize),
}

#[derive(Clone)]
struct Step {
    child: bool,
    tag: String,
    id: Option<String>,
    classes: Vec<String>,
}

impl Step {
    /// The steps of a selector, from the outside in. A `child` stands directly inside the step before it.
    fn all(selector: &str) -> Option<Vec<Step>> {
        let mut steps = Vec::new();
        let mut child = false;
        for text in selector.replace('>', " > ").split_whitespace() {
            if text != ">" {
                steps.push(Step::parse(text, std::mem::take(&mut child))?);
            } else if steps.is_empty() || std::mem::replace(&mut child, true) {
                return None;
            }
        }
        (!child).then_some(steps)
    }

    fn parse(text: &str, child: bool) -> Option<Step> {
        let text = if text.eq_ignore_ascii_case(":root") { "html" } else { text };
        if text.replace(HIDDEN, "").contains(['[', ':', '*', '@']) {
            return None;
        }
        let text = text.replace(HIDDEN, &format!(".{HIDDEN}"));
        let mut id = None;
        let mut names = text.split('.').map(|part| {
            let (name, own) = part.split_once('#').map_or((part, None), |(name, own)| (name, Some(own.to_string())));
            id = id.take().or(own);
            name
        });
        let tag = names.next()?.to_ascii_lowercase();
        let classes = names.map(String::from).collect();
        (id.as_deref() != Some("")).then_some(Step { child, tag, id, classes })
    }

    #[inline]
    fn fits(&self, tag: &str, id: &str, classes: &str) -> bool {
        if (!self.tag.is_empty() && self.tag != tag) || self.id.as_deref().is_some_and(|own| own != id) {
            return false;
        }
        match self.classes.as_slice() {
            [] => true,
            [one] => classes == one || (classes.len() > one.len() && classes.split_whitespace().any(|c| c == one)),
            many => many.iter().all(|class| classes.split_whitespace().any(|c| c == class)),
        }
    }
}

/// Whether the open elements fit the outer steps of a selector.
/// Steps joined by `>` fit as one run, and the innermost place for a run leaves the most room for the steps outside it.
fn surrounded(mut outer: &[Step], mut child: bool, mut open: &[Open<'_>]) -> bool {
    while !outer.is_empty() {
        let (rest, run) = outer.split_at(outer.iter().rposition(|step| !step.child).unwrap_or(0));
        let Some(inmost) = open.len().checked_sub(run.len()) else { return false };
        let lowest = if child { inmost } else { 0 };
        let fits = |at: &usize| run.iter().zip(&open[*at..]).all(|(step, el)| step.fits(&el.name, &el.id, &el.classes));
        let Some(at) = (lowest..=inmost).rev().find(fits) else { return false };
        (outer, open, child) = (rest, &open[..at], false);
    }
    true
}

/// The selector for the `hidden` attribute, which stands with the classes of an element.
const HIDDEN: &str = "[hidden]";

struct Open<'a> {
    name: Cow<'a, str>,
    own: Style,
    id: Cow<'a, str>,
    classes: Cow<'a, str>,
    display: Option<Display>,
    /// Whether the text in it stands apart from the text around it.
    block: bool,
    computed: Style,
    blocks: usize,
    height: f32,
    below: f32,
    titled: bool,
    /// The mark that ends a `q`.
    quote: Option<char>,
    /// Whether the close tag of an element around it stood in it.
    torn: bool,
    /// The kind that a heading gives to each block in it.
    title: Option<Kind>,
    /// Whether the heading ends after a few words. If not, only its first block is a title.
    ends: bool,
}

impl Styles {
    pub fn parse(css: &str) -> Styles {
        let mut styles = Styles::default();
        styles.parse_into(css);
        styles
    }

    /// The style sheets of a Kindle file, which can have rules for `@media amzn-kf8`.
    pub fn parse_kf8(css: &str) -> Styles {
        let mut styles = Styles { kf8: true, ..Styles::default() };
        styles.parse_into(css);
        styles
    }

    /// The styles of an old Kindle file. It has no sheet, and its attributes give the space and the indent of a paragraph.
    pub fn mobi7() -> Styles {
        Styles { mobi7: true, ..Styles::default() }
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
            let selectors = unwrapped(rest[..open].rsplit(['}', ';']).next().unwrap_or(""));
            rest = &rest[open + 1..];
            if selectors.get(..6).is_some_and(|name| name.eq_ignore_ascii_case("@media")) {
                if !self.on_screen(&selectors[6..]) {
                    rest = past_block(rest);
                }
                continue;
            }
            if selectors.starts_with('@') && !selectors.contains("font-face") && !selectors.contains("page") {
                continue;
            }
            let close = rest.find('}').unwrap_or(rest.len());
            let style = declared(&rest[..close]);
            rest = rest.get(close + 1..).unwrap_or("");
            for selector in selectors.split(',').filter(|selector| !selector.contains(['+', '~'])) {
                let Some(steps) = Step::all(selector) else { continue };
                let Some(last) = steps.last() else { continue };
                if steps.len() == 1 && last.classes.is_empty() && last.id.is_none() && !last.tag.is_empty() {
                    let slot = self.by_tag.entry(last.tag.clone()).or_default();
                    slot.0 = slot.0.over(style);
                    continue;
                }
                let weight = (steps.iter().filter(|step| step.id.is_some()).count(), steps.iter().map(|step| step.classes.len()).sum(), steps.iter().filter(|step| !step.tag.is_empty()).count());
                let idx = self.rules.len();
                if let Some(id) = &last.id {
                    self.by_id.entry(id.clone()).or_default().push(idx);
                } else if let Some(class) = last.classes.first() {
                    self.by_class.entry(class.clone()).or_default().push(idx);
                } else {
                    self.by_tag.entry(last.tag.clone()).or_default().1.push(idx);
                }
                self.rules.push(Rule { steps, style, weight });
            }
        }
    }

    /// Whether a media list can take in a screen. The size or the color that a query asks for does not count.
    pub fn on_screen(&self, media: &str) -> bool {
        media.split(',').any(|query| {
            let query = query.to_ascii_lowercase();
            let mut words = query.split_whitespace().peekable();
            let not = words.next_if_eq(&"not").is_some();
            words.next_if_eq(&"only");
            let kind = words.next().and_then(|word| word.split('(').next()).unwrap_or_default();
            let screen = matches!(kind, "" | "all" | "screen") || (self.kf8 && kind == "amzn-kf8");
            if not { !screen || query.contains('(') } else { screen }
        })
    }

    #[inline]
    fn of(&self, tag: &str, id: &str, classes: &str, open: &[Open<'_>], scratch: &mut Vec<usize>) -> Declared {
        if self.by_tag.is_empty() && self.by_class.is_empty() && self.by_id.is_empty() {
            return Declared::default();
        }
        let (base, complex) = match self.by_tag.get(tag) {
            Some((s, list)) => (*s, list.as_slice()),
            None => (Declared::default(), &[][..]),
        };
        let named = if id.is_empty() { None } else { self.by_id.get(id) };
        if complex.is_empty() && named.is_none() && (classes.is_empty() || self.by_class.is_empty()) {
            return base;
        }
        scratch.clear();
        let check = |indices: &[usize], scratch: &mut Vec<usize>| {
            for &i in indices {
                let (last, outer) = self.rules[i].steps.split_last().expect("a rule has a step");
                if last.fits(tag, id, classes) && surrounded(outer, last.child, open) {
                    scratch.push(i);
                }
            }
        };
        if !complex.is_empty() {
            check(complex, scratch);
        }
        if let Some(list) = named {
            check(list, scratch);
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

/// What follows a block of rules. A block with no end takes the rest of the sheet.
fn past_block(css: &str) -> &str {
    let mut depth = 1;
    let end = css.bytes().position(|b| {
        depth += match b {
            b'{' => 1,
            b'}' => -1,
            _ => 0,
        };
        depth == 0
    });
    end.map_or("", |end| &css[end + 1..])
}

/// A selector without the marks around it that hide a style sheet from old browsers and from XML.
fn unwrapped(selectors: &str) -> &str {
    let mut rest = selectors.trim_start();
    while let Some(after) = ["<!--", "-->", "<![CDATA[", "]]>"].iter().find_map(|mark| rest.strip_prefix(mark)) {
        rest = after.trim_start();
    }
    rest
}

fn declared(body: &str) -> Declared {
    let mut all = Declared::default();
    if body.is_empty() {
        return all;
    }
    for declaration in body.split(';') {
        let Some((name, value)) = declaration.split_once(':') else { continue };
        let (value, style) = match value.split_once('!') {
            None => (value.trim(), &mut all.plain),
            Some((value, mark)) if mark.trim().eq_ignore_ascii_case("important") => (value.trim(), &mut all.important),
            Some(_) => continue,
        };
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
        if matches!(value, "inherit" | "unset")
            && let Some(inherited) = inherited(name_cow.as_ref())
        {
            *style = style.over(inherited);
            continue;
        }
        match name_cow.as_ref() {
            "font" => {
                if let Some((italic, bold, size)) = font(value) {
                    (style.italic, style.bold, style.size) = (Some(italic), Some(bold), size.or(style.size));
                    style.code = fixed_width(value).or(style.code);
                }
            }
            "font-family" => style.code = fixed_width(value).or(style.code),
            "font-style" => style.italic = slanted(value).or(style.italic),
            "font-weight" => style.bold = heavy(value).or(style.bold),
            "text-align" => {
                style.align = match value {
                    "center" => Some(Align::Center),
                    "right" | "end" => Some(Align::End),
                    "left" | "start" | "justify" | "initial" | "-webkit-left" | "-webkit-auto" => Some(Align::Start),
                    _ => style.align,
                }
            }
            "text-transform" => {
                style.upper = match value {
                    "uppercase" => Some(true),
                    "none" | "capitalize" | "lowercase" | "initial" => Some(false),
                    _ => style.upper,
                }
            }
            "font-size" => style.size = font_size(value).or(style.size),
            "margin-left" => style.margin = length_or_auto(value).or(style.margin),
            "margin-top" => style.above = length_or_auto(value).or(style.above),
            "margin-bottom" => style.below = length_or_auto(value).or(style.below),
            "padding-left" => style.padding = length(value).or(style.padding),
            "margin" => {
                let [above, below, left] = [0, 2, 3].map(|at| side(value, at).and_then(length_or_auto));
                (style.above, style.below, style.margin) = (above.or(style.above), below.or(style.below), left.or(style.margin));
            }
            "padding" => style.padding = side(value, 3).and_then(length).or(style.padding),
            "text-indent" => style.indent = length(value).or(style.indent),
            "width" => style.wide = Some(value == "100%"),
            "height" => style.height = length_or_auto(value).map(|ems| if value.ends_with('%') { ems * (PAGE_HEIGHT / PAGE_WIDTH) } else { ems }).or(style.height),
            "vertical-align" => (style.raised, style.lowered) = (Some(value == "super"), Some(value == "sub")),
            "float" => style.float = Some(matches!(value, "left" | "right" | "inline-start" | "inline-end")),
            "display" => {
                style.display = match value {
                    "none" => Some(Display::None),
                    "inherit" => Some(Display::Inherit),
                    "inline" | "initial" | "unset" | "contents" => Some(Display::Inline),
                    value if value.contains("inline") => Some(Display::InlineBlock),
                    value if value.contains("list-item") => Some(Display::Item),
                    value if value.starts_with("ruby") => Some(Display::Inline),
                    value if BLOCKS.iter().any(|kind| value.starts_with(kind)) => Some(Display::Block),
                    _ => style.display,
                }
            }
            "list-style-type" => style.list = marker(value).or(style.list),
            "list-style" => {
                let known = value.split_whitespace().filter_map(marker).reduce(|one, other| if one == Marker::None { other } else { one });
                let plain = value.contains("url(") || value.split_whitespace().all(|word| matches!(word, "inside" | "outside"));
                style.list = if plain { Some(Marker::Bullet) } else { known.or(style.list) };
            }
            "white-space" => {
                style.space = match value {
                    "pre" | "pre-wrap" | "break-spaces" => Some(Space::All),
                    "pre-line" => Some(Space::Lines),
                    "normal" | "nowrap" | "initial" => Some(Space::Words),
                    _ => style.space,
                }
            }
            "quotes" => style.quotes = Some(value != "none" && !["\"\"", "''"].iter().any(|empty| value.starts_with(empty))),
            "text-decoration" | "text-decoration-line" => style.struck = Some(value.contains("line-through")),
            _ => {}
        }
    }
    all
}

fn marker(value: &str) -> Option<Marker> {
    Some(match value {
        "none" => Marker::None,
        "disc" | "circle" | "square" | "initial" => Marker::Bullet,
        "decimal" | "decimal-leading-zero" => Marker::Number,
        "lower-alpha" | "lower-latin" => Marker::Letter,
        "upper-alpha" | "upper-latin" => Marker::Capital,
        "lower-greek" => Marker::Greek,
        "lower-roman" => Marker::Roman,
        "upper-roman" => Marker::RomanCapital,
        _ => return None,
    })
}

/// The `type` attribute of a list or an item, where `a` and `A` are not the same.
fn marker_type(value: &str) -> Option<Marker> {
    match value.trim() {
        "1" => Some(Marker::Number),
        "a" => marker("lower-alpha"),
        "A" => marker("upper-alpha"),
        "i" => marker("lower-roman"),
        "I" => marker("upper-roman"),
        value => marker(&value.to_ascii_lowercase()),
    }
}

impl Marker {
    fn write(self, number: i64) -> String {
        match self {
            Marker::None => String::new(),
            Marker::Bullet => "• ".into(),
            Marker::Letter | Marker::Capital | Marker::Greek if number > 0 => {
                let alphabet = match self {
                    Marker::Letter => "abcdefghijklmnopqrstuvwxyz",
                    Marker::Capital => "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
                    _ => "αβγδεζηθικλμνξοπρστυφχψω",
                };
                let count = alphabet.chars().count() as i64;
                let (mut letters, mut left) = (Vec::new(), number);
                while left > 0 {
                    letters.extend(alphabet.chars().nth(((left - 1) % count) as usize));
                    left = (left - 1) / count;
                }
                format!("{}. ", letters.iter().rev().collect::<String>())
            }
            Marker::Roman | Marker::RomanCapital if (1..4000).contains(&number) => {
                let (mut roman, mut left) = (String::new(), number);
                for (worth, sign) in [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")] {
                    while left >= worth {
                        roman += sign;
                        left -= worth;
                    }
                }
                format!("{}. ", if self == Marker::Roman { roman } else { roman.to_uppercase() })
            }
            _ => format!("{number}. "),
        }
    }
}

/// The style that takes a property from the element around, if CSS passes that property down.
fn inherited(name: &str) -> Option<Style> {
    let (inherit, size) = match name {
        "font" => (ITALIC | BOLD, Some(Size::Times(1.0))),
        "font-size" => (0, Some(Size::Times(1.0))),
        "font-style" => (ITALIC, None),
        "font-weight" => (BOLD, None),
        "text-align" => (ALIGN, None),
        "text-transform" => (UPPER, None),
        "text-indent" => (INDENT, None),
        "list-style" | "list-style-type" => (LIST, None),
        "quotes" => (QUOTES, None),
        "white-space" => (SPACE, None),
        _ => return None,
    };
    Some(Style { inherit, size, ..Style::default() })
}

const PAGE_WIDTH: f32 = 30.0;
const PAGE_HEIGHT: f32 = 42.0;
const SIZES: Range<f32> = 0.3..6.0;
/// How the block kinds of `display` start. The last one is for the names of a single browser.
const BLOCKS: [&str; 6] = ["block", "flow", "table", "flex", "grid", "-"];

fn length_or_auto(value: &str) -> Option<f32> {
    if value == "auto" { Some(0.0) } else { length(value) }
}

fn length(value: &str) -> Option<f32> {
    if matches!(value, "0" | "initial" | "unset") {
        return Some(0.0);
    }
    let units = [("rem", 1.0), ("em", 1.0), ("px", 1.0 / 16.0), ("pt", 1.0 / 12.0), ("in", 6.0), ("cm", 2.36), ("mm", 0.236), ("%", PAGE_WIDTH / 100.0)];
    units.iter().find_map(|(unit, ems)| Some(value.strip_suffix(unit)?.trim().parse::<f32>().ok()? * ems).filter(|n| n.is_finite()))
}

/// A length in an attribute of an old Kindle file, where a plain number counts pixels.
fn attr_length(value: &str) -> Option<f32> {
    let value = value.trim().to_ascii_lowercase();
    length(&value).or_else(|| length(&format!("{value}px")))
}

fn side(value: &str, side: usize) -> Option<&str> {
    let mut it = value.split_whitespace();
    let a = it.next()?;
    let Some(b) = it.next() else { return Some(a) };
    let Some(c) = it.next() else { return Some(if side % 2 == 0 { a } else { b }) };
    let Some(d) = it.next() else { return Some([a, b, c, b][side]) };
    it.next().is_none().then_some([a, b, c, d][side])
}

/// The size an HTML 3 font step stands for, 1 to 7 or relative to 3, as browsers draw them.
fn font_step(value: &str) -> Option<f32> {
    let step: i32 = value.trim().parse().ok()?;
    let step = if value.trim().starts_with(['+', '-']) { 3i32.saturating_add(step) } else { step };
    Some([0.63, 0.82, 1.0, 1.13, 1.5, 2.0, 3.0][(step.clamp(1, 7) - 1) as usize])
}

fn slanted(value: &str) -> Option<bool> {
    match value {
        "normal" | "initial" => Some(false),
        _ => (value == "italic" || value.starts_with("oblique")).then_some(true),
    }
}

fn heavy(value: &str) -> Option<bool> {
    match value {
        "normal" | "initial" | "lighter" => Some(false),
        "bold" | "bolder" => Some(true),
        _ => value.parse::<f32>().ok().map(|weight| weight >= 600.0),
    }
}

/// The font of a typewriter, which books use for code.
fn fixed_width(fonts: &str) -> Option<bool> {
    ["monospace", "courier", "consolas"].iter().any(|name| fonts.contains(name)).then_some(true)
}

/// The `font` shorthand: the slant and the weight stand before the size, and both reset if it does not name them.
fn font(value: &str) -> Option<(bool, bool, Option<Size>)> {
    let (mut italic, mut bold) = (false, false);
    for word in value.split_whitespace() {
        let size = word.split('/').next().unwrap_or_default();
        if font_size(size).is_some() || length(size).is_some() {
            return Some((italic, bold, font_size(size)));
        }
        italic |= slanted(word) == Some(true);
        bold |= heavy(word) == Some(true);
    }
    None
}

fn font_size(value: &str) -> Option<Size> {
    let number = |unit: &str| value.strip_suffix(unit)?.trim().parse::<f32>().ok();
    let size = match value {
        "xx-large" => Size::Fixed(2.0),
        "x-large" => Size::Fixed(1.5),
        "large" => Size::Fixed(1.2),
        "medium" | "initial" => Size::Fixed(1.0),
        "small" => Size::Fixed(0.89),
        "x-small" | "xx-small" => Size::Fixed(0.75),
        "larger" => Size::Times(1.2),
        "smaller" => Size::Times(0.83),
        _ => number("rem").map(Size::Root)
            .or_else(|| number("em").map(Size::Times))
            .or_else(|| number("%").map(|n| Size::Times(n / 100.0)))
            .or_else(|| number("px").map(|n| Size::Fixed(n / 16.0)))
            .or_else(|| number("pt").map(|n| Size::Fixed(n / 12.0)))?,
    };
    match size {
        Size::Root(_) => Some(size),
        Size::Times(scale) | Size::Fixed(scale) => SIZES.contains(&scale).then_some(size),
    }
}

#[derive(Default)]
pub struct Parsed {
    pub blocks: Vec<Block>,
    raw: Vec<Raw>,
    /// The block that each id stands before, which is one past the last block for an id after the text.
    pub anchors: HashMap<String, usize>,
    /// Where the text of each block ends in the source.
    pub ends: Vec<usize>,
    /// How many sections with a title are open around each block. The title of a section does not count its own.
    pub sections: Vec<usize>,
    pub title: Option<String>,
}

#[derive(Clone, Copy, Default)]
struct Raw {
    size: f32,
    inset: f32,
    indented: bool,
    bold_line: bool,
    tagged: bool,
    above: f32,
    heading: f32,
}

pub struct Usual {
    size: f32,
    inset: f32,
    pub above: f32,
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
    pub fn settle(&mut self, usual: &Usual) {
        let own = middle(self.blocks.iter().zip(&self.raw).filter(|(_, raw)| !raw.tagged).map(|(block, raw)| (raw.size, block.text.len())).collect()).unwrap_or(usual.size);
        let lines = self.raw.iter().filter(|raw| !raw.tagged && (raw.size - own).abs() < 0.01).count();
        let body = if lines >= 5 { usual.size.max(own) } else { usual.size };
        for (block, raw) in self.blocks.iter_mut().zip(&self.raw) {
            block.spaced = raw.above - usual.above >= 0.5;
            if raw.heading > 0.0 && raw.size <= 0.8 * raw.heading && raw.size <= 1.05 * usual.size {
                block.kind = Kind::Heading(6);
            }
        }
        let mut dedication = None;
        for (i, (block, raw)) in self.blocks.iter_mut().zip(&self.raw).enumerate().filter(|(_, (_, raw))| !raw.tagged) {
            let size = raw.size / body;
            let short = (block.text.len() <= 120 || block.text.chars().count() <= 120) && !ruled(&block.text);
            let italic = 2 * block.marks.iter().filter(|mark| mark.italic).map(|mark| mark.range.len()).sum::<usize>() > block.text.len();
            let dedicated = short && (1.1..1.3).contains(&size) && italic && (block.align != Align::Center || dedication == Some(i));
            if dedicated {
                dedication = Some(i + 1);
            }
            let inset = |raw: &Raw| raw.inset - usual.inset >= 0.8;
            let titles = inset(raw) && self.raw.get(i + 1).is_some_and(|next| !next.tagged && inset(next));
            if short && size >= 1.3 {
                block.kind = Kind::Heading(2);
            } else if short && size >= 1.1 && !dedicated && !titles {
                block.kind = Kind::Heading(3);
            } else if inset(raw) {
                block.kind = Kind::Quote;
            } else if raw.bold_line && block.kind == Kind::Para {
                block.kind = Kind::Heading(3);
            }
            block.small = raw.size / usual.size <= 0.9;
        }
        for i in 1..self.blocks.len() {
            if matches!(self.blocks[i - 1].kind, Kind::Heading(_)) && ruled(&self.blocks[i].text) {
                self.blocks[i] = Block { kind: Kind::Break, ..Block::default() };
            }
        }
        let numbers: Vec<usize> = self.blocks.iter().map(|block| if block.kind == Kind::Quote && block.marker == 0 { own_marker(&block.text).unwrap_or(0) } else { 0 }).collect();
        for (i, block) in self.blocks.iter_mut().enumerate().filter(|(i, _)| numbers[*i] > 0) {
            if (i > 0 && numbers[i - 1] > 0) || numbers.get(i + 1).is_some_and(|next| *next > 0) {
                block.marker = numbers[i];
            }
        }
    }
}

pub fn blocks_with(src: &str, styles: &Styles, rename: impl Fn(&str) -> &str) -> Parsed {
    settled(read_with(src, styles, rename))
}

fn settled(mut parsed: Parsed) -> Parsed {
    let usual = usual([&parsed]);
    parsed.settle(&usual);
    parsed
}

pub fn read_with(src: &str, styles: &Styles, rename: impl Fn(&str) -> &str) -> Parsed {
    read_tokens(tokens(src), styles, rename)
}

pub fn read_fb2(src: &str, styles: &Styles, rename: impl Fn(&str) -> &str) -> Parsed {
    read_tokens(fb2_tokens(src), styles, rename)
}

fn read_tokens<'a>(mut all: Tokens<'a>, styles: &Styles, rename: impl Fn(&str) -> &str) -> Parsed {
    let mut b = Builder::new(styles);
    while let Some(token) = all.next() {
        match token {
            Token::Text(text) => b.text(text, false),
            Token::Literal(text) => b.text(text, true),
            Token::Tag(tag) => {
                if !tag.close && !tag.empty && tag.name == "div" && !b.text.is_empty() {
                    let mut peek = all;
                    if matches!(peek.next(), Some(Token::Tag(next)) if next.close && next.name == "div") {
                        b.anchor(tag.attr_cow("id"));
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
                b.tag(renamed, &tag, all);
            }
        }
    }
    b.finish(all.src.len())
}

pub fn read_with_embedded(src: &str, base: &Styles) -> Parsed {
    let mut tok = tokens(src);
    let mut b = Builder::new(base);
    while let Some(token) = tok.next() {
        match token {
            Token::Text(text) => b.text(text, false),
            Token::Literal(text) => b.text(text, true),
            Token::Tag(tag) => {
                if !tag.close && !tag.empty && tag.name == "div" && !b.text.is_empty() {
                    let mut peek = tok;
                    if matches!(peek.next(), Some(Token::Tag(next)) if next.close && next.name == "div") {
                        b.anchor(tag.attr_cow("id"));
                        tok = peek;
                        continue;
                    }
                }
                if tag.name == "style" && !tag.body.trim().is_empty() && b.styles.on_screen(&tag.attr("media").unwrap_or_default()) {
                    // An XML writer stores the `>` of a selector as an entity, but not in a CDATA section.
                    let css = if tag.body.contains("<![CDATA[") { Cow::Borrowed(tag.body) } else { html_escape::decode_html_entities(tag.body) };
                    b.styles.to_mut().parse_into(&css);
                }
                b.tag(tag.name.clone(), &tag, tok);
            }
        }
    }
    b.finish(src.len())
}

pub fn blocks(src: &str) -> Parsed {
    blocks_with(src, &Styles::default(), |name| name)
}

struct Builder<'a, 's> {
    styles: Cow<'s, Styles>,
    out: Parsed,
    text: String,
    marks: Vec<Mark>,
    struck: Vec<Range<usize>>,
    /// Where the code around the text starts.
    code: usize,
    at: usize,
    size_single: Option<(f32, usize)>,
    sizes: Vec<(f32, usize)>,
    in_para: bool,
    open: Vec<Open<'a>>,
    scratch: Vec<usize>,
    quote: u32,
    skip: u32,
    hidden: u32,
    in_title: bool,
    grouped: bool,
    lists: Vec<List>,
    marker: String,
    marked: usize,
    /// Whether the next block starts an item of the innermost list.
    item: bool,
    margin: f32,
    spacer: f32,
    padded: bool,
    links: Vec<Link>,
    href: Option<(usize, String)>,
}

struct List {
    number: i64,
    /// The first block of each item, and the length of the marker that it got.
    items: Vec<(usize, usize)>,
}

#[inline]
pub(super) fn is_block(name: &str) -> bool {
    matches!(name, "p" | "div" | "li" | "td" | "th" | "tr" | "dt" | "dd" | "pre" | "section" | "article" | "body" | "html" | "ul" | "ol" | "dl" | "table" | "caption" | "header" | "footer" | "main" | "nav" | "aside" | "address" | "details" | "summary" | "fieldset" | "legend" | "figure" | "figcaption" | "center" | "blockquote" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "title-info" | "epigraph" | "poem" | "stanza")
}

#[inline]
fn is_inline(name: &str) -> bool {
    matches!(name, "a" | "abbr" | "acronym" | "b" | "bdo" | "big" | "cite" | "code" | "del" | "dfn" | "em" | "font" | "i" | "ins" | "kbd" | "mark" | "q" | "s" | "samp" | "small" | "span" | "strike" | "strong" | "sub" | "sup" | "tt" | "u" | "var")
}

#[inline]
fn is_heading(name: &str) -> bool {
    matches!(name.as_bytes(), [b'h', b'1'..=b'6'])
}

#[inline]
fn is_title(name: &str) -> bool {
    is_heading(name) || name == "hgroup"
}

/// Whether a heading has a close tag and holds no more than a title. Some books put a whole chapter in a heading.
fn ends_soon(name: &str, rest: Tokens<'_>) -> bool {
    let mut length = 0;
    for token in rest {
        match token {
            Token::Text(text) | Token::Literal(text) => length += text.trim().chars().count(),
            Token::Tag(tag) if is_heading(&tag.name) => return tag.close && tag.name == name,
            Token::Tag(_) => {}
        }
        if length > LONGEST_TITLE {
            return false;
        }
    }
    false
}

#[inline]
fn is_void(name: &str) -> bool {
    matches!(name, "br" | "hr" | "img" | "image" | "meta" | "link" | "input" | "col" | "mbp:pagebreak")
}

/// The characters that have a small form above the line, with that form, and those that have one below it.
const RAISED: (&str, &str) = ("0123456789+-−=()abcdefghijklmnoprstuvwxyzABDEGHIJKLMNOPRTUVWβγδφχ", "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁻⁼⁽⁾ᵃᵇᶜᵈᵉᶠᵍʰⁱʲᵏˡᵐⁿᵒᵖʳˢᵗᵘᵛʷˣʸᶻᴬᴮᴰᴱᴳᴴᴵᴶᴷᴸᴹᴺᴼᴾᴿᵀᵁⱽᵂᵝᵞᵟᵠᵡ");
const LOWERED: (&str, &str) = ("0123456789+-−=()aehijklmnoprstuvxβγρφχ", "₀₁₂₃₄₅₆₇₈₉₊₋₋₌₍₎ₐₑₕᵢⱼₖₗₘₙₒₚᵣₛₜᵤᵥₓᵦᵧᵨᵩᵪ");

const LONGEST_TITLE: usize = 300;

/// A gap wider than this many spaces does not leave room for the text after it.
const WIDEST_GAP: usize = 40;

/// A space in the text of a file. A vertical tab counts too, as it does for `char::is_whitespace`.
#[inline]
fn is_space(b: u8) -> bool {
    b.is_ascii_whitespace() || b == 0x0B
}

impl<'a, 's> Builder<'a, 's> {
    fn new(styles: &'s Styles) -> Builder<'a, 's> {
        Builder {
            styles: Cow::Borrowed(styles),
            out: Parsed::default(),
            text: String::new(),
            marks: Vec::new(),
            struck: Vec::new(),
            code: 0,
            at: 0,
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
            item: false,
            margin: 0.0,
            spacer: 0.0,
            padded: false,
            links: Vec::new(),
            href: None,
        }
    }

    #[inline]
    fn style(&self) -> Style {
        self.open.last().map_or(Style::default(), |el| el.computed)
    }

    fn tag(&mut self, name_cow: Cow<'a, str>, tag: &Tag<'a>, rest: Tokens<'a>) {
        let known = ["math", "svg", "image", "case"].into_iter().find(|known| name_cow.strip_suffix(known).is_some_and(|prefix| prefix.ends_with(':')));
        let name_cow = known.map_or(name_cow, Cow::Borrowed);
        let name = name_cow.as_ref();
        // A place just before a close tag is still in the block that the tag ends.
        self.at = tag.at + tag.close as usize;
        if tag.close {
            return self.close(name);
        }
        // A head with no close tag must not hide the page after it.
        let mut in_head = rest.map_while(|token| match token {
            Token::Tag(tag) => (tag.name != "body").then_some(tag.close && tag.name == "head"),
            _ => Some(false),
        });
        if name == "head" && !tag.empty && !in_head.any(|ends| ends) {
            return;
        }
        if let Some(ended) = self.ended_by(name) {
            self.close(&ended);
        }
        let ends = if self.styles.mobi7 {
            name == "hr" || (is_block(name) && !matches!(name, "html" | "body" | "caption" | "tr" | "td" | "th"))
        } else {
            name == "p" && self.open.iter().rposition(|open| !is_inline(&open.name)).is_some_and(|at| self.open[at].name == "p" && (self.open[at].torn || at + 1 == self.open.len()))
        };
        if ends {
            self.end_paragraph();
        }
        let attrs = TagAttrs::parse(tag.attrs);
        let id = attrs.id.and_then(decode_attr).unwrap_or_default();
        let mut classes = attrs.class.and_then(decode_attr).unwrap_or_default();
        if attrs.hidden {
            classes = format!("{classes} {HIDDEN}").into();
        }
        let align = attrs.align.and_then(|align| match align.trim().to_ascii_lowercase().as_str() {
            "center" => Some(Align::Center),
            // On a table, a side is the place of the table and not of its text.
            _ if name == "table" => None,
            "right" => Some(Align::End),
            "left" | "justify" => Some(Align::Start),
            _ => None,
        });
        let mut own = match name {
            "i" | "em" | "cite" | "dfn" | "var" => Style { italic: Some(true), ..Style::default() },
            "b" | "strong" => Style { bold: Some(true), ..Style::default() },
            "sup" => Style { raised: Some(true), ..Style::default() },
            "sub" => Style { lowered: Some(true), ..Style::default() },
            "small" => Style { size: Some(Size::Times(0.83)), ..Style::default() },
            "big" => Style { size: Some(Size::Times(1.2)), ..Style::default() },
            "del" | "s" | "strike" => Style { struck: Some(true), ..Style::default() },
            "center" => Style { align: Some(Align::Center), ..Style::default() },
            "math" if tag.attr_raw("display").is_some_and(|display| display.eq_ignore_ascii_case("block")) => Style { display: Some(Display::Block), align: Some(Align::Center), ..Style::default() },
            "code" | "tt" | "kbd" | "samp" => Style { code: Some(true), ..Style::default() },
            "pre" => Style { code: Some(true), space: Some(Space::All), indent: Some(0.0), align, ..Style::default() },
            // Old Mobipocket files size their headings with `<font size="5">`.
            "font" => Style { size: attrs.size.and_then(decode_attr).and_then(|size| font_step(&size)).map(Size::Fixed), ..Style::default() },
            "img" | "image" => Style { wide: Some(attrs.width == Some("100%")), ..Style::default() },
            "ul" | "ol" | "li" => {
                let usual = match name {
                    "ul" => Some(Marker::Bullet),
                    "ol" => Some(Marker::Number),
                    _ => None,
                };
                Style { list: attrs.kind.and_then(marker_type).or(usual), align, ..Style::default() }
            }
            _ => Style { align, ..Style::default() },
        };
        if self.styles.mobi7 && is_block(name) && !matches!(name, "table" | "tr" | "td" | "th") {
            (own.above, own.indent) = (attrs.height.and_then(attr_length), attrs.width.and_then(attr_length));
            own.margin = own.indent.filter(|indent| *indent < 0.0).map(|indent| -indent);
        }
        if attrs.hidden {
            own.display = Some(Display::None);
        }
        let inline = attrs.style.and_then(decode_attr).map_or_else(Declared::default, |s| declared(&s));
        let sheet = self.styles.of(name, &id, &classes, &self.open, &mut self.scratch);
        let mut style = own.over(sheet.plain).over(inline.plain).over(sheet.important).over(inline.important);
        if style.display == Some(Display::Inherit) {
            style.display = self.open.last().map(|outer| outer.display.unwrap_or(if outer.block { Display::Block } else { Display::Inline }));
        }
        // The reading of a word in Chinese or Japanese has no place in the line of the word.
        if matches!(name, "rt" | "rp" | "rtc") {
            style.display = Some(Display::None);
        }
        let item = matches!(style.display, None | Some(Display::Item));
        if style.display == Some(Display::Item) {
            style.display = Some(Display::Block);
        }
        // A sheet that sets terms in a line ends the line with `dd:after`, which is not read here.
        let in_line = style.display == Some(Display::Inline) && style.float != Some(true) && !matches!(name, "dt" | "dd");
        let drawn = matches!(name, "math" | "svg");
        let block = self.skip == 0 && if drawn { style.display == Some(Display::Block) } else { is_block(name) && !in_line };
        let shown = self.hidden == 0 && style.display != Some(Display::None);
        let picture = if shown && matches!(name, "img" | "image") {
            let src = attrs.src.or(attrs.xlink_href).or(attrs.href).and_then(decode_attr).map(Cow::into_owned);
            src.or_else(|| attrs.recindex.and_then(decode_attr).map(|rc| format!("recindex:{}", rc.trim())))
        } else {
            None
        };
        let breaks = match name {
            "head" | "guide" | "hgroup" => !tag.empty,
            "hr" => !self.grouped,
            "mbp:pagebreak" => true,
            _ => picture.is_some() || (block && !self.grouped),
        };
        if breaks {
            self.flush();
        }
        let title = match name.as_bytes() {
            b"hgroup" => Some(Kind::Heading(self.title_level())),
            [b'h', level @ b'1'..=b'6'] if block => Some(Kind::Heading(if self.grouped { 2 } else { level - b'0' })),
            _ => None,
        };
        self.anchor(attrs.id.filter(|id| !id.is_empty()).or(attrs.name.filter(|_| name == "a")).and_then(decode_attr));
        match name {
            "a" if !tag.empty => {
                self.close_link();
                let href = attrs
                    .href
                    .or(attrs.xlink_href)
                    .and_then(decode_attr)
                    .map(Cow::into_owned)
                    .or_else(|| attrs.filepos.and_then(decode_attr).map(|fp| format!("filepos:{}", fp.trim())));
                self.href = href.map(|href| (self.text.len(), href));
            }
            "br" => self.push_raw('\n'),
            "hr" if self.grouped => self.text(" ", true),
            "hr" if shown && self.skip == 0 => {
                self.at = tag.at + 1;
                self.place(Block { kind: Kind::Break, ..Block::default() }, Raw { tagged: true, ..Raw::default() });
            }
            _ if block && self.grouped => self.push_raw('\n'),
            "p" if in_line => self.in_para = true,
            "li" | "td" | "th" if in_line => self.text(" ", true),
            _ if block => {
                self.in_para = matches!(name, "p" | "blockquote") || (drawn && self.in_para);
                if name == "li" {
                    let kind = if item { style.list.or(self.style().list).unwrap_or(Marker::Bullet) } else { Marker::None };
                    let mut number = 1;
                    if let Some(list) = self.lists.last_mut().filter(|_| item) {
                        list.number = attrs.value.and_then(|value| value.trim().parse().ok()).unwrap_or(list.number.saturating_add(1));
                        number = list.number;
                    }
                    self.item = !tag.empty;
                    self.marker = if tag.empty { String::new() } else { kind.write(number) };
                    if kind == Marker::None {
                        style.indent = style.indent.or(self.style().indent).or(Some(0.0));
                    }
                }
            }
            _ => {}
        }
        if let Some(src) = picture {
            let alt = attrs.alt.and_then(decode_attr).map(Cow::into_owned).unwrap_or_default();
            self.at = tag.at + 1;
            self.place(Block { kind: Kind::Image, text: alt, align: Align::Center, wide: style.wide == Some(true), image: Some(src), ..Block::default() }, Raw { tagged: true, ..Raw::default() });
        }
        if !tag.empty && !is_void(name) {
            if let Some(Size::Root(by)) = style.size {
                let root = self.open.first().filter(|open| open.name == "html").map_or(1.0, |open| open.computed.scale());
                style.size = Some(by * root).filter(|size| *size >= SIZES.start).map(|size| Size::Fixed(size.min(SIZES.end)));
            }
            // Many sheets take `sup` back to the baseline and then lift it with `top`.
            if (style.raised, style.lowered) == (Some(false), Some(false)) {
                (style.raised, style.lowered) = (own.raised, own.lowered);
            }
            if in_line && is_heading(name) {
                style = Style { bold: Some(true), ..Style::default() }.over(style);
            }
            if style.display == Some(Display::Block) && style.float == Some(true) && !self.text.contains(char::is_alphanumeric) {
                style.display = Some(Display::Float);
            }
            match style.display {
                Some(Display::None) => self.hidden += 1,
                Some(Display::Block) if !block => self.push_raw('\n'),
                _ => {}
            }
            // A list with no markers stands apart from the text only by the space that a browser gives each list.
            if matches!(name, "ul" | "ol") && self.lists.is_empty() && style.list.or(self.style().list) == Some(Marker::None) {
                (style.above, style.below) = (style.above.or(Some(1.0)), style.below.or(Some(1.0)));
            }
            match name {
                "math" => {
                    self.text(&formula(tag, rest), true);
                    self.skip += 1;
                }
                // The other half of an `epub:switch` is for readers that show no formulas.
                "head" | "svg" | "guide" | "case" => self.skip += 1,
                "title" => self.in_title = true,
                "blockquote" => self.quote += 1,
                "hgroup" => self.grouped = true,
                "ul" | "ol" => {
                    let first = attrs.start.filter(|_| name == "ol").and_then(|first| first.trim().parse::<i64>().ok()).unwrap_or(1);
                    self.lists.push(List { number: first.saturating_sub(1), items: Vec::new() });
                }
                _ => {}
            }
            if block {
                self.margin = self.margin.max(style.above.unwrap_or(0.0));
            }
            let outer = self.style();
            let computed = style.inside(outer);
            let quote = if name == "q" && shown && self.skip == 0 && !self.in_title && computed.quotes != Some(false) { self.quote_marks(rest) } else { None };
            let mark_changed = (outer.italic == Some(true), outer.bold == Some(true)) != (computed.italic == Some(true), computed.bold == Some(true));
            let struck_changed = (outer.struck == Some(true)) != (computed.struck == Some(true));
            if mark_changed {
                self.close_mark();
            }
            if struck_changed {
                self.close_struck();
            }
            if computed.code == Some(true) && outer.code != Some(true) {
                self.code = self.text.len();
            }
            let ends = title.is_some() && (name == "hgroup" || ends_soon(name, rest));
            self.open.push(Open {
                name: name_cow,
                own: style,
                id,
                classes,
                display: style.display,
                block,
                computed,
                blocks: self.out.blocks.len(),
                height: style.height.unwrap_or(0.0),
                below: style.below.unwrap_or(0.0),
                titled: false,
                quote: quote.map(|(_, end)| end),
                torn: false,
                title,
                ends,
            });
            if mark_changed {
                self.open_mark();
            }
            if struck_changed {
                self.open_struck();
            }
            if let Some((start, _)) = quote {
                self.text(start, true);
            }
        }
    }

    /// A FictionBook has one tag for the title of a section, a poem and a stanza.
    /// The title of a poem names a part of the book only if the section has no title and no prose before its first poem.
    fn title_level(&self) -> u8 {
        match self.open.as_slice() {
            [.., around, poem] if poem.name == "poem" && matches!(around.name.as_ref(), "section" | "body") && self.out.blocks[around.blocks..].iter().find(|block| !matches!(block.kind, Kind::Image | Kind::Break | Kind::Quote)).is_none_or(|first| first.unindented) => 2,
            [.., verse] if matches!(verse.name.as_ref(), "poem" | "stanza") => 3,
            _ => 2,
        }
    }

    /// The marks around a `q`, which a reader has to add. A book that types them too gets no second pair.
    fn quote_marks(&self, rest: Tokens<'a>) -> Option<(&'static str, char)> {
        let (marks, typed) = if self.open.iter().all(|open| open.name != "q") { (("“", '”'), ['“', '„', '«', '»', '"']) } else { (("‘", '’'), ['‘', '‚', '‹', '›', '\'']) };
        let first = rest.map_while(|token| match token {
            Token::Text(text) => Some(decoded(text)),
            Token::Literal(text) => Some(Cow::Borrowed(text)),
            Token::Tag(tag) => (tag.name != "q").then_some(Cow::Borrowed("")),
        }).find(|text| !text.trim_matches(blank).is_empty());
        let typed = self.text.ends_with(typed) || first.is_some_and(|text| text.trim_start_matches(blank).starts_with(typed));
        (!typed).then_some(marks)
    }

    /// HTML ends a paragraph where the next block starts. The inline elements that are open in it go on.
    fn end_paragraph(&mut self) {
        let from = self.open.iter().rposition(|open| matches!(open.name.as_ref(), "table" | "caption" | "td" | "th")).map_or(0, |at| at + 1);
        let Some(at) = self.open[from..].iter().rposition(|open| open.name == "p").map(|at| from + at) else { return };
        self.lift(at);
        self.close("p");
    }

    /// Puts an open element inside those that stand in it, so that it can end alone. They lose the style that it gave them.
    fn lift(&mut self, at: usize) {
        let now = self.style();
        let mut lifted = self.open.remove(at);
        let mut outer = at.checked_sub(1).map_or(Style::default(), |at| self.open[at].computed);
        for open in &mut self.open[at..] {
            open.computed = open.own.inside(outer);
            outer = open.computed;
        }
        lifted.computed = now;
        self.open.push(lifted);
    }

    /// The open element that a new tag ends, as in a list with no `</li>`.
    fn ended_by(&self, name: &str) -> Option<Cow<'a, str>> {
        if (self.in_title || self.hidden > 0)
            && is_block(name)
            && let Some(open) = self.open.iter().find(|open| matches!(open.name.as_ref(), "title" | "rt" | "rp" | "rtc"))
        {
            return Some(open.name.clone());
        }
        let (ends, within): (&[&str], &[&str]) = match name {
            "li" => (&["li"], &["ul", "ol"]),
            "dt" | "dd" => (&["dt", "dd"], &["dl"]),
            "td" | "th" => (&["td", "th"], &["tr", "table"]),
            "tr" => (&["tr"], &["table"]),
            "thead" | "tbody" | "tfoot" => (&["thead", "tbody", "tfoot", "tr"], &["table"]),
            "rt" | "rp" => (&["rt", "rp"], &["ruby", "rtc"]),
            "rb" | "rtc" => (&["rt", "rp", "rtc"], &["ruby"]),
            _ => return None,
        };
        let from = self.open.iter().rposition(|open| within.contains(&open.name.as_ref())).map_or(0, |at| at + 1);
        self.open[from..].iter().find(|open| ends.contains(&open.name.as_ref())).map(|open| open.name.clone())
    }

    fn close(&mut self, name: &str) {
        let at = self.open.iter().rposition(|open| open.name == name);
        let closed = at.map(|at| &self.open[at]).filter(|open| open.block).map(|open| (open.blocks, open.height, open.below));
        let block = closed.is_some() || (at.is_none() && is_block(name));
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
            "head" | "guide" | "hgroup" => self.flush(),
            "blockquote" | "ul" | "ol" | "li" if block => self.flush(),
            _ if block && !self.grouped => self.flush(),
            _ => {}
        }
        if let Some((_, _, below)) = closed {
            self.margin = self.margin.max(below);
        }
        if let Some(mut at) = at {
            let shown = self.skip == 0 && self.hidden == 0 && !self.in_title;
            if shown && is_inline(name) && self.open[at..].iter().any(|open| open.block) {
                self.open[at + 1..].iter_mut().for_each(|open| open.torn = true);
                self.lift(at);
                at = self.open.len() - 1;
            }
            self.pop_open(at);
        }
    }

    fn pop_open(&mut self, at: usize) {
        let old = self.style();
        let mut breaks = 0usize;
        let mut check_title = false;
        let mut check_grouped = false;
        while self.open.len() > at {
            let closed = self.open.pop().unwrap();
            match closed.display {
                Some(Display::None) => self.hidden = self.hidden.saturating_sub(1),
                Some(Display::Block) if !closed.block => breaks += 1,
                Some(Display::Float) if !closed.block && !self.starts_a_word() => breaks += 1,
                _ => {}
            }
            match closed.name.as_ref() {
                "head" | "svg" | "math" | "guide" | "case" => self.skip = self.skip.saturating_sub(1),
                "blockquote" => self.quote = self.quote.saturating_sub(1),
                "li" => {
                    self.marker.clear();
                    self.item = false;
                }
                "ul" | "ol" => {
                    if let Some(list) = self.lists.pop() {
                        self.keep_own_markers(&list.items);
                    }
                }
                "title" => check_title = true,
                "hgroup" => {
                    check_grouped = true;
                    if let Some(section) = self.open.last_mut().filter(|open| open.name == "section") {
                        section.titled |= self.out.blocks[closed.blocks..].iter().any(|block| matches!(block.kind, Kind::Heading(_)));
                    }
                }
                _ => {}
            }
            if let Some(mark) = closed.quote {
                self.close_quote(mark, closed.blocks);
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
        let struck_changed = (old.struck == Some(true)) != (next.struck == Some(true));
        if struck_changed {
            self.close_struck();
        }
        for _ in 0..breaks {
            self.push_raw('\n');
        }
        if mark_changed {
            self.open_mark();
        }
        if struck_changed {
            self.open_struck();
        }
    }

    /// Ends a `q` that started before the block `from`. Its last block can be complete.
    fn close_quote(&mut self, mark: char, from: usize) {
        if !self.text.is_empty() {
            self.text.push(mark);
        } else if let Some(block) = self.out.blocks[from..].last_mut().filter(|block| !block.text.is_empty() && block.kind != Kind::Image) {
            block.text.push(mark);
        }
    }

    /// Whether the paragraph so far is a drop cap, with perhaps a quotation mark beside it.
    fn starts_a_word(&self) -> bool {
        let start = self.text.get(self.marked..).unwrap_or_default().trim_end();
        start.chars().count() <= 3 && start.ends_with(|c: char| c.is_alphabetic() || matches!(c, '“' | '‘' | '’' | '"' | '\'' | '«' | '„'))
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
    fn open_struck(&mut self) {
        if self.style().struck == Some(true) {
            self.struck.push(self.text.len()..self.text.len());
        }
    }

    #[inline]
    fn close_struck(&mut self) {
        let at = self.text.len();
        if let Some(range) = self.struck.last_mut().filter(|range| range.start == range.end) {
            range.end = at;
            if range.start == at {
                self.struck.pop();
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

    fn text(&mut self, raw: &str, literal: bool) {
        let decode = || if literal { Cow::Borrowed(raw) } else { decoded(raw) };
        if self.in_title {
            let decoded = decode();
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
        let decoded = decode();
        let s = decoded.as_ref();

        let script = raised || lowered;
        let space = style.space.unwrap_or(Space::Words);
        if !upper && !script && space == Space::Words {
            let bytes = s.as_bytes();
            let len = bytes.len();
            let mut i = 0usize;
            let before_len = self.text.len();
            let mut marker_added = 0usize;
            let mut had_non_ws = false;
            while i < len && self.can_mend() {
                let c = s[i..].chars().next().unwrap();
                if !unseen(c) {
                    self.mend(&s[i..]);
                    if c.is_whitespace() {
                        break;
                    }
                    self.text.push(c);
                    had_non_ws = true;
                }
                i += c.len_utf8();
            }
            while i < len {
                let b = bytes[i];
                if b <= b' ' && is_space(b) {
                    if !self.text.is_empty() && !matches!(self.text.as_bytes().last(), Some(b' ' | b'\n')) {
                        if self.text.as_bytes().last().is_some_and(|&last| last.is_ascii_uppercase() || last >= 0x80) {
                            self.mend(" ");
                        }
                        self.text.push(' ');
                    }
                    i += 1;
                    while i < len && is_space(bytes[i]) {
                        i += 1;
                    }
                    continue;
                }
                if unseen(b as char) {
                    i += 1;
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
                                self.mend(" ");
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
                    marker_added = self.start_item();
                }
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
                            if is_space(cur) || unseen(cur as char) {
                                break;
                            }
                            i += 1;
                            continue;
                        }
                        if matches!(cur, b'.' | b'!' | b'?') && i + 1 < len {
                            let next = bytes[i + 1];
                            if next.is_ascii_uppercase() || matches!(next, b'"' | b'\'' | b')') || next >= 0x80 {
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
                            if i < len && !is_space(bytes[i]) {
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
                if i < len && !is_space(bytes[i]) {
                    let next = |at: usize| s[at..].char_indices().find(|&(_, c)| !unseen(c)).map(|(skipped, c)| (c, at + skipped + c.len_utf8()));
                    if self.text.ends_with(['.', '!', '?']) {
                        if let Some((c, after)) = next(i).filter(|(c, _)| matches!(c, '"' | '\'' | ')' | '’')) {
                            self.text.push(c);
                            i = after;
                        }
                        if let Some((c, after)) = next(i).filter(|(c, _)| c.is_uppercase()) {
                            self.text.push(c);
                            i = after;
                            self.mend(&s[i..]);
                        }
                    } else if self.text.ends_with('”') {
                        self.mend(&s[i..]);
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
        let cased = |c: char| if upper { c.to_uppercase().next().unwrap_or(c) } else { c };
        let small = |c: char| small(cased(c), raised);
        let whole = script && self.is_script(s, raised, small);
        let mut gap = 0;
        for (at, c) in s.char_indices().filter(|&(_, c)| !unseen(c)) {
            if space != Space::Words && c == '\n' {
                self.push_raw('\n');
                gap = 0;
                continue;
            }
            if !script && gap == 0 && self.text.as_bytes().last().is_some_and(|&last| last.is_ascii_uppercase() || last >= 0x80) {
                self.mend(&s[at..]);
            }
            if c.is_whitespace() {
                self.padded |= c == '\u{a0}' && self.text.is_empty();
                if space == Space::All {
                    gap += if c == '\t' { 8 - gap % 8 } else { 1 };
                } else if !self.text.is_empty() && !self.text.ends_with([' ', '\n']) {
                    self.text.push(' ');
                }
                continue;
            }
            self.push_gap(std::mem::take(&mut gap));
            self.start_item();
            match c {
                c if whole || (script && c.is_ascii_digit()) => self.text.push(small(c).unwrap_or(c)),
                c if upper => self.text.extend(c.to_uppercase()),
                c => self.text.push(c),
            }
        }
        self.push_gap(gap);
    }

    /// Puts the marker of a list item before its first word. Returns the length of the marker.
    fn start_item(&mut self) -> usize {
        if self.marker.is_empty() || !self.text.trim_start_matches('\u{a0}').is_empty() {
            return 0;
        }
        let marker = std::mem::take(&mut self.marker);
        self.text.insert_str(0, &marker);
        self.shift(0, marker.len());
        self.marked = marker.len();
        marker.len()
    }

    /// Keeps a gap as wide as it is in the file. A line can end at its last space, but not at the start of a line.
    fn push_gap(&mut self, width: usize) {
        let ends = width > 0 && !self.text.is_empty() && !self.text.ends_with(['\n', ' ', '\u{a0}']);
        self.text.extend(std::iter::repeat_n('\u{a0}', width.min(WIDEST_GAP) - usize::from(ends)));
        if ends {
            self.text.push(' ');
        }
    }

    /// Whether raised or lowered text shows in small characters. If not, only its digits do, as in `3rd`.
    fn is_script(&self, text: &str, raised: bool, small: impl Fn(char) -> Option<char>) -> bool {
        let text = text.trim_matches(blank);
        if !text.chars().all(|c| blank(c) || small(c).is_some()) {
            return false;
        }
        if !text.contains(char::is_alphabetic) {
            return true;
        }
        let before = self.text.chars().next_back().filter(|c| !c.is_whitespace());
        let one_word = !text.contains(char::is_whitespace) || text.contains(['+', '-', '−', '=']);
        // At the start of a paragraph, a capital is a drop cap, but a small letter or a number is the mark of a note.
        let mark = text.starts_with(|c: char| c.is_ascii_digit()) || (text.chars().count() == 1 && text.contains(char::is_lowercase));
        one_word && (before.is_some() || mark) && !(raised && ends_a_word(before, text))
    }

    /// Whether the end of the text can be part of a place where a space was lost.
    #[inline]
    fn can_mend(&self) -> bool {
        self.text.chars().next_back().is_some_and(|c| matches!(c, '.' | '!' | '?' | '"' | '\'' | ')' | '’' | '”') || c.is_uppercase())
    }

    /// Puts back the space that some files lose between two sentences. `rest` is the text that comes next.
    fn mend(&mut self, rest: &str) {
        let mut back = self.text.chars().rev();
        let Some(last) = back.next().filter(|c| *c == '”' || c.is_uppercase()) else { return };
        let at = self.text.len() - if last == '”' { 0 } else { last.len_utf8() };
        if at > self.code && self.style().code == Some(true) {
            return;
        }
        let mut rest = rest.chars().filter(|&c| !unseen(c));
        let Some(next) = rest.next() else { return };
        if last == '”' {
            if !next.is_alphabetic() || !self.quote_ends(next) {
                return;
            }
        } else {
            if !next.is_lowercase() && !(next.is_whitespace() && matches!(last, 'A' | 'I')) {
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
            // `fmt.Println(x)` and `Example.Com.au` are names.
            if next.is_lowercase() {
                let mut rest = rest.skip_while(|c| c.is_alphanumeric());
                match rest.next() {
                    Some('(' | '/' | '_' | '@') => return,
                    Some('.') if rest.next().is_some_and(char::is_lowercase) => return,
                    _ => {}
                }
            }
            let word = self.text.rsplit([' ', '\n']).next().unwrap_or_default();
            if word.contains(['/', '@']) || word.starts_with("www.") {
                return;
            }
        }
        self.text.insert(at, ' ');
        self.shift(at, 1);
    }

    /// Whether the `”` at the end of the text ends the words of a person. It can also start them, as in Swedish, or end a name: `“i”s`.
    fn quote_ends(&self, next: char) -> bool {
        let quoted = self.text.strip_suffix('”').unwrap_or_default();
        let stops = quoted.ends_with(['.', '!', '?', ',', '…']);
        match quoted.rfind(['“', '„', '”']) {
            Some(at) if quoted[at..].starts_with('”') => (stops || next.is_uppercase()) && quoted[..at].chars().next_back().is_none_or(char::is_whitespace),
            Some(_) => next.is_uppercase() || !quoted.ends_with(char::is_alphanumeric),
            None => stops,
        }
    }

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
        self.struck.iter_mut().for_each(moved);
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

    fn close_link(&mut self) -> Option<String> {
        let (start, href) = self.href.take()?;
        let end = self.text.trim_end().len();
        if start < end {
            self.links.push(Link { range: start..end, href: href.clone(), to: None });
        }
        Some(href)
    }

    fn flush(&mut self) {
        // The mark before a `q` with blocks in it goes to the first of them.
        if matches!(self.text.get(self.marked..).unwrap_or_default().trim_end(), "“" | "‘" | "“‘") && self.open.iter().any(|open| open.quote.is_some()) {
            return;
        }
        self.close_mark();
        self.close_struck();
        let href = self.close_link();
        let end = self.text.trim_end().len();
        self.text.truncate(end);
        let padded = std::mem::take(&mut self.padded);
        if self.text.is_empty() {
            self.spacer += if padded { 1.0 } else { 0.0 };
            self.size_single = None;
            self.sizes.clear();
            self.marks.clear();
            self.struck.clear();
            self.links.clear();
        } else {
            self.emit();
        }
        self.code = 0;
        self.open_mark();
        self.open_struck();
        self.href = href.map(|href| (0, href));
    }

    fn emit(&mut self) {
        let style = self.style();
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
        let struck = std::mem::take(&mut self.struck).into_iter().map(|range| range.start..range.end.min(end)).filter(|range| range.start < range.end).collect();
        let bold_line = marks.len() == 1 && marks[0].bold && !marks[0].italic && marks[0].range == (0..end) && text.split_whitespace().count() <= 12 && !text.ends_with('.') && style.align != Some(Align::End);
        let heading = self.open.iter().rev().find(|open| is_heading(&open.name)).map_or(0.0, |open| open.computed.scale());
        let block_size = match self.size_single.take() {
            Some((s, w)) if w > 0 => s,
            _ => middle(std::mem::take(&mut self.sizes)).unwrap_or(1.0),
        };
        let title = self.open.iter().rev().find(|open| is_title(&open.name)).and_then(|open| open.title);
        let raw = Raw { size: block_size, inset: style.inset(), indented: style.indent.is_some_and(|indent| indent > 0.2), bold_line, tagged: title.is_some(), heading, ..Raw::default() };
        let kind = title.unwrap_or(if self.quote > 0 { Kind::Quote } else { Kind::Para });
        let links = std::mem::take(&mut self.links);
        let paragraph = self.in_para;
        let marked = std::mem::take(&mut self.marked);
        let mut continues = false;
        let first = std::mem::take(&mut self.item);
        if let Some(list) = self.lists.last_mut() {
            if first {
                list.items.push((self.out.blocks.len(), marked));
            } else {
                let in_item = self.open.iter().rev().find(|open| matches!(open.name.as_ref(), "li" | "ul" | "ol")).is_some_and(|open| open.name == "li");
                continues = in_item && list.items.last().is_some_and(|&(item, _)| self.out.blocks[item].marker > 0);
            }
        }
        let numbered = marked == 0 && hang > 0.0 && text.starts_with(|c: char| c.is_ascii_digit());
        let marker = if numbered { own_marker(&text).unwrap_or(0) } else if marked == 0 { own_bullet(&text) } else { marked };
        let unindented = style.indent.is_some_and(|indent| indent.abs() <= 0.2);
        continues &= marker == 0 && hang == 0.0;
        self.place(Block { kind, text, marks, struck, links, align: style.align.unwrap_or_default(), paragraph, marker, level: self.lists.len().saturating_sub(1), hang, unindented, continues, ..Block::default() }, raw);
    }

    fn keep_own_markers(&mut self, items: &[(usize, usize)]) {
        let own = |block: &Block, cut: usize| own_marker(&block.text[cut..]);
        if items.is_empty() || !items.iter().all(|&(item, cut)| own(&self.out.blocks[item], cut).is_some()) {
            return;
        }
        for &(item, cut) in items {
            let block = &mut self.out.blocks[item];
            let kept = own(block, cut).unwrap_or(0);
            block.text.drain(..cut);
            block.marker = kept;
            let back = |range: &mut Range<usize>| *range = range.start.saturating_sub(cut)..range.end.saturating_sub(cut);
            block.marks.iter_mut().for_each(|mark| back(&mut mark.range));
            block.struck.iter_mut().for_each(back);
            block.links.iter_mut().for_each(|link| back(&mut link.range));
        }
    }

    fn anchor(&mut self, id: Option<Cow<'_, str>>) {
        if let Some(id) = id.filter(|id| !id.is_empty()) {
            self.out.anchors.entry(id.into_owned()).or_insert(self.out.blocks.len());
        }
    }

    fn finish(mut self, end: usize) -> Parsed {
        self.at = end;
        self.flush();
        self.out
    }

    fn place(&mut self, block: Block, raw: Raw) {
        if let Some(open) = self.open.iter_mut().rev().find(|open| is_title(&open.name)).filter(|open| !open.ends) {
            open.title = None;
        }
        self.out.ends.push(self.at);
        self.out.sections.push(self.open.iter().filter(|open| open.titled).count());
        self.out.blocks.push(block);
        self.out.raw.push(Raw { above: std::mem::take(&mut self.margin) + std::mem::take(&mut self.spacer), ..raw });
    }
}

/// A formula on one line: its `alttext`, or else what stands in it, as in `x²` and `(a+b)/2`.
fn formula<'a>(math: &Tag<'a>, rest: Tokens<'a>) -> String {
    let alt = math.attr("alttext").unwrap_or_default();
    // Many tools store TeX there.
    if !alt.trim().is_empty() && !alt.contains(['\\', '{', '$']) {
        return alt;
    }
    let mut open = vec![(math.clone(), Vec::new())];
    let up = |open: &mut Vec<(Tag<'a>, Vec<String>)>| {
        let (tag, parts) = open.pop().expect("an element is open");
        open.last_mut().expect("the formula is open").1.push(on_one_line(&tag, &parts));
    };
    for token in rest {
        let (raw, tag) = match token {
            Token::Text(text) => (decoded(text), None),
            Token::Literal(text) => (Cow::Borrowed(text), None),
            Token::Tag(tag) => (Cow::Borrowed(""), Some(tag)),
        };
        let Some(tag) = tag else {
            let (tag, parts) = open.last_mut().expect("the formula is open");
            let text = if tag.own_name() == "mtext" { &raw } else { raw.trim() };
            if !text.is_empty() {
                parts.push(text.to_string());
            }
            continue;
        };
        if tag.close {
            let Some(at) = open.iter().rposition(|(open, _)| open.own_name() == tag.own_name()).filter(|at| *at > 0) else { break };
            while open.len() > at {
                up(&mut open);
            }
        } else if tag.own_name() == "math" {
            break;
        } else {
            let empty = tag.empty;
            open.push((tag, Vec::new()));
            if empty {
                up(&mut open);
            }
        }
    }
    while open.len() > 1 {
        up(&mut open);
    }
    // The marks for a function, a product, a list and a sum that a formula does not show.
    let text = on_one_line(math, &open[0].1).replace("\u{2061}(", "(").replace(['\u{2061}', '\u{2064}'], " ").replace(['\u{2062}', '\u{2063}'], "");
    if text.trim().is_empty() { alt } else { text }
}

fn on_one_line(tag: &Tag<'_>, parts: &[String]) -> String {
    match (tag.own_name(), parts) {
        ("annotation" | "annotation-xml" | "mphantom", _) => String::new(),
        ("mspace", _) => " ".into(),
        ("msup" | "mover", [base, high]) => format!("{base}{}", script(high, '^')),
        ("msub" | "munder", [base, low]) => format!("{base}{}", script(low, '_')),
        ("msubsup" | "munderover", [base, low, high]) => format!("{base}{}{}", script(low, '_'), script(high, '^')),
        ("mfrac", [over, under]) if tag.attr("linethickness").is_some_and(|line| line.trim_end_matches(|c: char| !c.is_ascii_digit()).trim().parse() == Ok(0.0)) => format!("{over} {under}"),
        ("mfrac", [over, under]) => format!("{}/{}", grouped(over), grouped(under)),
        ("msqrt", _) => format!("√{}", grouped(&parts.concat())),
        ("mroot", [inner, root]) => format!("{}√{}", script(root, '^'), grouped(inner)),
        ("mfenced", _) => {
            let mark = |name: &str, usual: &str| tag.attr(name).map_or_else(|| usual.to_string(), |mark| squash(&mark));
            let between: Vec<char> = mark("separators", ",").chars().filter(|c| *c != ' ').collect();
            let mut line = mark("open", "(");
            for (i, part) in parts.iter().enumerate() {
                line.extend(i.checked_sub(1).and_then(|i| between.get(i).or(between.last())));
                line += part;
            }
            line + &mark("close", ")")
        }
        ("mtr" | "mtable", _) => parts.join(" "),
        _ => parts.iter().fold(String::new(), |line, part| {
            let numbers = line.ends_with(|c: char| c.is_ascii_digit()) && part.starts_with(|c: char| c.is_ascii_digit());
            let after_mark = line.ends_with(char::is_alphanumeric) && part.starts_with(char::is_alphanumeric) && line.rsplit(' ').next().is_some_and(|word| word.contains(['^', '_', '/']));
            let apart = numbers || after_mark;
            line + if apart { " " } else { "" } + part
        }),
    }
}

/// A part above or below the line. A part that has no small characters follows a `^` or a `_`.
fn script(text: &str, mark: char) -> String {
    let small = |c: char| small(c, mark == '^').filter(|_| !c.is_alphabetic());
    let sign = !text.contains(|c: char| c.is_alphanumeric() || c == '∞');
    text.chars().map(small).collect::<Option<String>>().unwrap_or_else(|| if sign { text.into() } else { format!("{mark}{}", grouped(text)) })
}

/// The form of a character above the line, or else below it.
fn small(c: char, raised: bool) -> Option<char> {
    let (plain, small) = if raised { RAISED } else { LOWERED };
    plain.chars().zip(small.chars()).find(|(plain, _)| *plain == c).map(|(_, small)| small)
}

/// Whether raised letters are the end of a number or of a short name, which people also write on the line: `3rd`, `XIXe`, `McKay`.
fn ends_a_word(before: Option<char>, letters: &str) -> bool {
    matches!(
        (before, letters),
        (_, "st" | "nd" | "rd" | "th" | "ST" | "ND" | "RD" | "TH")
            | (Some('0'..='9' | 'I' | 'V' | 'X' | 'L' | 'C' | 'D' | 'M'), "e" | "er" | "re")
            | (Some('M'), "c" | "r" | "rs" | "me" | "lle")
            | (Some('S'), "t" | "te" | "r")
            | (Some('D' | 'J'), "r")
    )
}

fn grouped(text: &str) -> String {
    let one = text.chars().count() == 1 || text.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    let closed = text.strip_prefix('(').and_then(|text| text.strip_suffix(')')).is_some_and(|text| !text.contains(['(', ')']));
    if one || closed { text.into() } else { format!("({text})") }
}

fn own_marker(text: &str) -> Option<usize> {
    let (word, _) = text.split_once(' ')?;
    let inner = word.strip_prefix('(').unwrap_or(word).strip_suffix(['.', ')'])?;
    let digits = inner.len() <= 3 && inner.bytes().all(|b| b.is_ascii_digit());
    let roman = inner.len() <= 4 && inner.bytes().all(|b| matches!(b.to_ascii_lowercase(), b'i' | b'v' | b'x'));
    let letter = inner.len() == 1 && inner.bytes().all(|b| b.is_ascii_alphabetic());
    (!inner.is_empty() && (digits || roman || letter)).then_some(word.len() + 1)
}

fn ruled(text: &str) -> bool {
    text.chars().count() >= 3 && text.chars().all(|c| matches!(c, '_' | '-' | '–' | '—' | '─' | '━' | '='))
}

fn own_bullet(text: &str) -> usize {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(bullet @ ('•' | '◦' | '▪' | '■' | '●' | '○' | '‣')), Some(' ')) => bullet.len_utf8() + 1,
        _ => 0,
    }
}

fn glued(text: &str) -> Option<usize> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let after = text[digits..].strip_prefix('.')?;
    ((1..=3).contains(&digits) && after.starts_with(|c: char| c.is_alphabetic() || matches!(c, '“' | '‘' | '"'))).then_some(digits + 1)
}

/// Soft hyphens and control characters. The text index puts control characters around the words that it finds.
fn unseen(c: char) -> bool {
    c == '\u{ad}' || (c < ' ' && !c.is_whitespace())
}

fn blank(c: char) -> bool {
    c.is_whitespace() || unseen(c)
}

pub fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_finds_only_the_whole_word() {
        let find = |text: &str, word: &str| find_ascii_ci(text.as_bytes(), word.as_bytes());
        for (text, word) in [
            ("She used the last of the lamp oil", "see"),
            ("The Book of Psalms", "all"),
            ("Alfred Tennyson", "free"),
            ("I watched a video tonight and slept", "do"),
            ("In 45:16 it says that they were", "4:16"),
        ] {
            assert_eq!(find(text, word), None, "{word} in {text}");
        }
        assert_eq!(find("She used the lamp and then could SEE the sea", "see"), Some(33));
    }

    #[test]
    fn a_cdata_section_shows_its_text_as_written() {
        let p = blocks("<p><![CDATA[Write &lt;b&gt; for bold, a < b && c]]> &amp; go</p>");
        assert_eq!(p.blocks[0].text, "Write &lt;b&gt; for bold, a < b && c & go");
    }

    #[test]
    fn a_doctype_with_a_list_of_its_own_is_not_text() {
        let list = r#"<!DOCTYPE html PUBLIC "a" "b" [ <!ENTITY foo "a]>b"> <!-- it's ]> --> <?go ]> ?> <!ELEMENT p ANY> ] >"#;
        for doctype in [list, "<!doctype html []>", "<!DOCTYPE html>", "<!DOCTYPE html [ <!ENTITY foo \"foo\">"] {
            let p = blocks(&format!("{doctype}<html><body><p>One</p><p>[2]></p></body></html>"));
            let texts: Vec<_> = p.blocks.iter().map(|b| b.text.as_str()).collect();
            assert_eq!(texts, ["One", "[2]>"], "{doctype}");
        }
    }

    #[test]
    fn the_first_rule_inside_a_wrapper_counts() {
        for css in ["<![CDATA[ p { text-align: center } ]]>", "<!-- p { text-align: center } -->", "p.x { text-align: right } ]]>\n<!--\n<![CDATA[p { text-align: center }"] {
            assert_eq!(blocks_with("<p>One</p>", &Styles::parse(css), |name| name).blocks[0].align, Align::Center, "{css}");
        }
    }

    #[test]
    fn the_font_shorthand_sets_slant_weight_and_size() {
        let read = |value: &str| {
            let style = declared(&format!("font-style: italic; font: {value}")).plain;
            (style.italic, style.bold, style.size)
        };
        assert_eq!(read("bold 1.6em/1.2 serif"), (Some(false), Some(true), Some(Size::Times(1.6))));
        assert_eq!(read("oblique small-caps 700 12pt / 1.2 \"Bold Face\", serif"), (Some(true), Some(true), Some(Size::Fixed(1.0))));
        assert_eq!(read("400 medium serif"), (Some(false), Some(false), Some(Size::Fixed(1.0))));
        assert_eq!(read("italic 8em serif"), (Some(true), Some(false), None));
        assert_eq!(read("inherit"), (None, None, Some(Size::Times(1.0))));
        assert_eq!(read("caption"), (Some(true), None, None));
    }

    #[test]
    fn a_value_that_cannot_be_read_leaves_the_one_before_it() {
        let read = |css: &str| declared(css).plain;
        assert_eq!(read("font-size: 1.5em; font-size: 6vw; font-size: calc(1rem + 2vw)").size, Some(Size::Times(1.5)));
        assert_eq!(read("font-size: 1.5em; font: italic 8em serif").size, Some(Size::Times(1.5)));
        assert_eq!(read("font-style: italic; font-style: var(--slant); font-weight: 700; font-weight: heavy; text-align: right; text-align: middle"), read("font-style: italic; font-weight: bold; text-align: right"));
        assert_eq!(read("text-transform: uppercase; text-transform: var(--case); display: none; display: oeb-page-head"), read("text-transform: uppercase; display: none"));
        assert_eq!(read("margin: 1em 2em; margin: 0 5vw 3em; margin-bottom: calc(1em + 1vh); padding: 1em; padding: 1vw; text-indent: 1em; text-indent: 3vw; height: 2em; height: 9vh"), read("margin: 0 0 3em 2em; padding: 0 0 0 1em; text-indent: 1em; height: 2em"));
    }

    #[test]
    fn auto_takes_a_margin_or_a_height_away() {
        let read = |css: &str| declared(css).plain;
        let none = read("margin: 0; height: 0");
        assert_eq!(read("margin: 1em 2em; height: 3em; margin: auto; height: auto"), none);
        assert_eq!(read("margin: 1em 2em; margin-left: auto; margin-top: auto; margin-bottom: auto; height: auto"), none);
        assert_eq!(read("padding: 2em; padding: auto; text-indent: 1em; text-indent: auto"), read("padding: 2em; text-indent: 1em"));
        let styles = Styles::parse(".note p { margin: 0 3em } .note p.title { margin: 0 auto; text-align: center }");
        let p = blocks_with(r#"<div class="note"><p class="title">A short title</p></div><p>A paragraph of ordinary text, which is long enough to be the usual text of the book.</p>"#, &styles, |name| name);
        assert_eq!((p.blocks[0].kind, p.blocks[0].align), (Kind::Para, Align::Center));
    }

    #[test]
    fn an_important_declaration_wins() {
        let styles = Styles::parse("p { text-align: center !important } p.x { text-align: right } .w { font-weight: bold ! important; font-weight: normal } .v { font-weight: bold !IMPORTANT } .n { font-weight: bold !ie } .h { display: none !important }");
        let page = r#"<p class="x">Sheet.</p><p style="text-align: left">Inline.</p><p style="text-align: right !important">Both.</p><p class="w">Bold.</p><p class="v">Bold.</p><p class="n">Not bold.</p><p class="h" style="display: block">Gone.</p>"#;
        let seen: Vec<_> = blocks_with(page, &styles, |name| name).blocks.iter().map(|b| (b.align, b.marks.len())).collect();
        assert_eq!(seen, [(Align::Center, 0), (Align::Center, 0), (Align::End, 0), (Align::Center, 1), (Align::Center, 1), (Align::Center, 0)]);
    }

    #[test]
    fn rules_for_other_media_do_not_count() {
        let page = r#"<p class="kf8">New</p><p class="mobi">Old</p>"#;
        let texts = |styles: &Styles| blocks_with(page, styles, |name| name).blocks.into_iter().map(|b| b.text).collect::<Vec<_>>();
        let pair = "@media amzn-kf8 { .x { width: 1em } .mobi { display: none } } @media amzn-mobi { .x { width: 1em } .kf8 { display: none } }";
        assert_eq!(texts(&Styles::parse(pair)), ["New", "Old"]);
        assert_eq!(texts(&Styles::parse_kf8(pair)), ["New"]);
        for (media, applies) in [
            ("print", false), ("PRINT, speech", false), ("not screen", false), ("only print and (color)", false),
            ("", true), ("all", true), ("print, screen", true), ("not print", true), ("only screen and (min-width: 20em)", true), ("(orientation:portrait)", true), ("not all and (monochrome)", true),
        ] {
            let css = format!("@media {media} {{ .mobi {{ display: none }} }} .kf8 {{ text-align: center }}");
            let shown = blocks_with(page, &Styles::parse(&css), |name| name).blocks;
            assert_eq!((shown.len(), shown[0].align), (if applies { 1 } else { 2 }, Align::Center), "{media}");
            let embedded = format!("<style media=\"{media}\">.mobi {{ display: none }}</style>{page}");
            assert_eq!(read_with_embedded(&embedded, &Styles::default()).blocks.len(), shown.len(), "{media}");
        }
    }

    #[test]
    fn a_child_selector_needs_the_element_right_outside() {
        let bold = |selector: &str, page: &str| {
            let styles = Styles::parse(&format!("{selector} {{ font-weight: bold }}"));
            !blocks_with(page, &styles, |name| name).blocks[0].marks.is_empty()
        };
        let nested = r#"<div class="a"><div class="b"><div class="a"><blockquote><p>One.</p></blockquote></div></div></div>"#;
        for (selector, fits) in [
            ("blockquote > p", true), ("blockquote>p", true), (".a > p", false), (".a p", true),
            (".a > blockquote > p", true), (".b > blockquote p", false), (".b > .a p", true), (".a > .b p", true),
            (".a > .b > p", false), (".a > .b .a p", true), (".b .b p", false), ("> p", false), ("blockquote >", false),
        ] {
            assert_eq!(bold(selector, nested), fits, "{selector}");
        }
    }

    #[test]
    fn a_rule_can_name_an_element_by_its_id() {
        let align = |css: &str| blocks_with(r#"<div id="head" class="top"><p id="ded" class="a b">One.</p></div>"#, &Styles::parse(css), |name| name).blocks[0].align;
        for css in [
            "#ded { text-align: center }", "p#ded.a { text-align: center }", "p.b#ded { text-align: center }",
            "#head p { text-align: center }", "div.top#head > #ded { text-align: center }",
            "#ded { text-align: center } div.top p.a.b { text-align: right }", "p#ded { text-align: center } #ded { text-align: right }",
        ] {
            assert_eq!(align(css), Align::Center, "{css}");
        }
        for css in ["#head { font-style: italic } #other { text-align: center }", "div#ded { text-align: center }", "#ded #ded { text-align: center }", "p#other { text-align: center }", "#Ded { text-align: center }"] {
            assert_eq!(align(css), Align::Start, "{css}");
        }
    }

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
    fn control_characters_are_not_text() {
        let p = blocks("<p>\u{2}“a\u{1}b \u{1} <i>fa\u{1f}ith</i>\u{1} too”</p><p style=\"text-transform: uppercase\">c\u{1}d</p><p>\u{1}</p>");
        assert_eq!(p.blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["“ab faith too”", "CD"]);
        assert_eq!(p.blocks[0].marks[0].range, 6..11);
        let p = blocks("<p>note<sup>\u{1}a\u{2}</sup> <q>\u{1}“Yes”</q> It ended.\u{1}The next.</p><pre>a\u{1}  b</pre>");
        assert_eq!(p.blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["noteᵃ “Yes” It ended. The next.", "a\u{a0} b"]);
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
    fn a_style_element_can_hold_entities() {
        for css in ["div.c &gt; p { text-align: center }", "<![CDATA[ div.c > p { text-align: center } ]]>"] {
            let p = read_with_embedded(&format!("<style>{css}</style><div class=\"c\"><p>One</p></div><p>Two</p>"), &Styles::default());
            assert_eq!((p.blocks[0].align, p.blocks[1].align), (Align::Center, Align::Start), "{css}");
        }
    }

    #[test]
    fn a_page_can_put_a_prefix_before_its_tags() {
        let page = r#"<h:html xmlns:h="http://www.w3.org/1999/xhtml"><h:head><h:title>Name</h:title><h:style>p.c { text-align: center }</h:style></h:head><h:body><h:h1>One</h:h1><h:p class="c">Two <h:i>three</h:i></h:p></h:body></h:html>"#;
        let p = read_with_embedded(page, &Styles::default());
        let seen: Vec<_> = p.blocks.iter().map(|b| (b.kind, b.text.as_str(), b.align, b.marks.len())).collect();
        assert_eq!(seen, [(Kind::Heading(1), "One", Align::Start, 0), (Kind::Para, "Two three", Align::Center, 1)]);
        assert_eq!(p.title.as_deref(), Some("Name"));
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
    fn inherit_takes_the_style_of_the_element_around() {
        let styles = Styles::parse("a, span, .same { font-style: inherit; font-weight: unset } .up { font-style: italic; text-align: right; text-transform: uppercase; font-size: 2em; text-indent: 2em } .same { font-style: inherit; font-size: inherit; text-align: inherit; text-transform: inherit; text-indent: inherit } .own { font-style: inherit; font-style: italic } .start { text-align: initial }");
        let read = |page: &str| blocks_with(page, &styles, |name| name).blocks.remove(0);
        assert_eq!(read("<p><i>See <a href='x'>the <b>book</b></a> now</i></p>").marks, blocks("<p><i>See the <b>book</b> now</i></p>").blocks[0].marks);
        let quiet = read(r#"<div style="text-align: center"><p class="up same">One</p></div>"#);
        assert_eq!((quiet.text.as_str(), quiet.kind, quiet.align, quiet.marks.len(), quiet.unindented), ("One", Kind::Para, Align::Center, 0, false));
        assert_eq!(read(r#"<p><i class="same">One</i></p>"#).marks, []);
        assert_eq!(read(r#"<p><b class="own">One</b></p>"#).marks, [Mark { range: 0..3, italic: true, bold: true }]);
        assert_eq!(read(r#"<center><p class="start">One</p></center>"#).align, Align::Start);
    }

    #[test]
    fn only_a_block_display_breaks_a_line() {
        let read = |display: &str, page: &str| blocks_with(page, &Styles::parse(&format!(".k {{ display: {display} }}")), |name| name).blocks[0].text.clone();
        let page = r#"<p>She read <span class="k">the word</span> twice.</p>"#;
        for display in ["inline", "inline-block", "inline-flex", "inline-table", "inline flex", "contents", "initial", "unset", "ruby-text"] {
            assert_eq!(read(display, page), "She read the word twice.", "{display}");
        }
        for display in ["block", "table", "flex", "inherit"] {
            assert_eq!(read(display, page), "She read\nthe word\ntwice.", "{display}");
        }
        assert_eq!(read("inherit", r#"<p><i>She read <span class="k">the word</span> twice.</i></p>"#), "She read the word twice.");
    }

    #[test]
    fn a_drop_cap_stays_with_its_word() {
        let read = |css: &str, page: &str| blocks_with(page, &Styles::parse(css), |name| name).blocks[0].text.clone();
        let cap = r#"<p>“<span class="cap"><b>I</b></span>t was cold.</p>"#;
        assert_eq!(read(".cap { display: block; float: left }", cap), "“It was cold.");
        assert_eq!(read("span.cap { float: left } .cap { display: block }", cap), "“It was cold.");
        assert_eq!(read(".cap { display: block; float: left } span.cap { float: none }", cap), "“\nI\nt was cold.");
        let floats = ".cap { display: block; float: left }";
        assert_eq!(read(floats, r#"<p><span class="cap">A</span> man came.</p>"#), "A man came.");
        assert_eq!(read(floats, r#"<p><span class="cap">A </span>man came.</p>"#), "A man came.");
        assert_eq!(read(floats, r#"<p><span class="cap">“</span><span class="cap">L’</span>été vint.</p>"#), "“L’été vint.");
        assert_eq!(read(floats, r#"<ol><li><span class="cap">I</span>t was cold.</li></ol>"#), "1. It was cold.");
        assert_eq!(read(floats, r#"<p><span class="cap">12</span>In those days</p>"#), "12\nIn those days");
        assert_eq!(read(floats, r#"<p><span class="cap">A note</span>The text</p>"#), "A note\nThe text");
        assert_eq!(read(floats, r#"<p>The text<span class="cap">b</span>goes on</p>"#), "The text\nb\ngoes on");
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
    fn a_size_in_rem_counts_from_the_html_element() {
        let body = "<p>A paragraph of ordinary text, which is long enough to be the usual text of the book.</p>";
        let seen = |css: &str| {
            let page = format!("<html><body><aside><p>A line aside</p></aside><h1><span>A head</span></h1><div>A plain line</div>{body}</body></html>");
            blocks_with(&page, &Styles::parse(css), |name| name).blocks.iter().map(|b| (b.kind, b.small)).collect::<Vec<_>>()
        };
        let plain = [(Kind::Para, false), (Kind::Heading(1), false), (Kind::Para, false), (Kind::Para, false)];
        assert_eq!(seen("aside { font-size: 0.8rem } p { font-size: 1rem }"), plain);
        assert_eq!(seen("aside { font-size: 1.2rem } p { font-size: 1rem }"), plain);
        assert_eq!(seen("html { font-size: 20px } p { font-size: 1rem }"), plain);
        assert_eq!(seen("html { font-size: 62.5% } body { font-size: 1.6rem } p { font-size: 1.6rem }"), plain);
        assert_eq!(seen("html { font-size: 62.5% } body { font-size: 1.6rem } div { font-size: 8rem }")[2], (Kind::Heading(2), false));
        assert_eq!(seen("html { font-size: 1.25rem } div { font-size: 1.5rem }")[2], (Kind::Heading(2), false));
        assert_eq!(seen(":root { font-size: 62.5% } body { font-size: 100% } p { font-size: 1rem }"), plain);
        assert_eq!(seen("div { font-size: 9rem }")[2], (Kind::Heading(2), false));
    }

    #[test]
    fn a_space_lost_between_sentences_comes_back() {
        let p = blocks("<p>He fed them all.A small lunch! <b>I</b> say, “You!”Then he left.Whoever has a Ph.D or a B.Sc knows www.Example.com.</p>");
        assert_eq!(p.blocks[0].text, "He fed them all. A small lunch! I say, “You!” Then he left. Whoever has a Ph.D or a B.Sc knows www.Example.com.");
        assert_eq!(&p.blocks[0].text[p.blocks[0].marks[0].range.clone()], "I");
        for (page, text) in [("Il a fini.<b>É</b>coute-moi.", "Il a fini. Écoute-moi."), ("Er kam an.<i>&Uuml;</i>ber Nacht.", "Er kam an. Über Nacht."), ("Он ушёл.О<a id='p'></a>на осталась.", "Он ушёл. Она осталась.")] {
            assert_eq!(blocks(&format!("<p>{page}</p>")).blocks[0].text, text);
        }
        for (page, text) in [
            ("C’est fini.École fermée. Он ушёл.Она осталась. It ended.\u{ad}The next.", "C’est fini. École fermée. Он ушёл. Она осталась. It ended. The next."),
            ("”Hej”, sade han. ”God dag.” ”<i>Hej!</i>”Sedan gick han.", "”Hej”, sade han. ”God dag.” ”Hej!” Sedan gick han."),
            ("Dot your “i”s. “Yes,”he said. “Hello”<i>World</i>", "Dot your “i”s. “Yes,” he said. “Hello” World"),
            ("“Stop ‘No.’”he said. “Wait—”he said.", "“Stop ‘No.’” he said. “Wait—” he said."),
            ("“Hello.”<sup>12</sup> Then “bye”<a>3</a>.", "“Hello.”¹² Then “bye”3."),
            ("<code>fmt.Println</code> and <tt><b>list</b>.<b>Add</b></tt> end.<code>List</code> is", "fmt.Println and list.Add end. List is"),
            ("fmt.Println(x) is at Example.Com.au", "fmt.Println(x) is at Example.Com.au"),
        ] {
            assert_eq!(blocks(&format!("<p>{page}</p>")).blocks[0].text, text);
        }
        let css = Styles::parse(".c { font-family: 'Courier New', monospace }");
        assert_eq!(blocks_with("<p><span class='c'>list.Add x</span></p>", &css, |name| name).blocks[0].text, "list.Add x");
    }

    #[test]
    fn preformatted_text_keeps_its_lines() {
        let read = |page: &str| blocks(page).blocks.iter().map(|block| block.text.replace('\u{a0}', "_")).collect::<Vec<_>>();
        assert_eq!(read("<pre class='x'>\n  <b>if</b> a:\r\n    b.C(1)   # d \n\n\t<i>e</i>\n</pre><p>f\n g</p>"), ["__if a:\n____b.C(1)__ # d\n\n________e", "f g"]);
        assert_eq!(read("<ul><li><pre> a\n b</pre></li><li><pre> </pre>c</li></ul>"), ["• _a\n_b", "• c"]);
        assert_eq!(read("<p style='white-space: pre-line'>a\n  b  c</p><pre style='white-space: normal'>a\n b</pre>"), ["a\nb c", "a b"]);
    }

    #[test]
    fn a_small_letter_above_or_below_the_line_stays_small() {
        let read = |page: &str| blocks(&format!("<p>{page}</p>")).blocks[0].text.clone();
        assert_eq!(read("2<sup>n</sup> 10<sup>-3</sup> x<sub>n+1</sub> T<sub>max</sub> note<sup>a</sup> e<sup>ix</sup> Cl<sup>-</sup> A<sup>T</sup>"), "2ⁿ 10⁻³ xₙ₊₁ Tₘₐₓ noteᵃ eⁱˣ Cl⁻ Aᵀ");
        assert_eq!(read("1<sup>st</sup> 4<sup>TH</sup> XIX<sup>e</sup> M<sup>c</sup>Kay x<sup>q</sup> <sub>see note</sub> a<sup>[b2]</sup>"), "1st 4TH XIXe McKay xq see note a[b²]");
        assert_eq!(read("<sup>12a</sup> One"), "¹²ᵃ One");
        assert_eq!(read("<sup>T</sup>he man"), "The man");
    }

    #[test]
    fn a_heading_stays_one_around_a_picture_or_a_block() {
        let kinds = |page: &str| blocks(page).blocks.iter().map(|block| (block.kind, block.text.clone())).collect::<Vec<_>>();
        let (title, para) = (|level, text: &str| (Kind::Heading(level), text.to_string()), |text: &str| (Kind::Para, text.to_string()));
        assert_eq!(kinds("<h2><img src='a.png'/>One</h2><p>Two</p>"), [(Kind::Image, String::new()), title(2, "One"), para("Two")]);
        assert_eq!(kinds("<h1><div>One</div><div>Two</div></h1>Three"), [title(1, "One"), title(1, "Two"), para("Three")]);
        assert_eq!(kinds("<div><h2><img src='a.png'/></h2>One</div>"), [(Kind::Image, String::new()), para("One")]);
        assert_eq!(kinds("<h2>One<p>Two</p><p>Three</p>"), [title(2, "One"), para("Two"), para("Three")]);
        let chapter = "<p>He went home.</p>".repeat(40);
        assert_eq!(kinds(&format!("<h2>{chapter}</h2>"))[..2], [title(2, "He went home."), para("He went home.")]);
        assert_eq!(kinds("<hgroup><p>One</p><hr/><p>Two</p></hgroup><p>Three</p>"), [title(2, "One\nTwo"), para("Three")]);
    }

    #[test]
    fn a_later_paragraph_goes_on_in_its_list_item() {
        let p = blocks("<ol><li><p>One</p><p>More</p><ul><li>In</li></ul><p>Last</p></li><li>Two</li></ol><p>After</p><ul style='list-style: none'><li><p>A</p><p>B</p></li></ul>");
        let later: Vec<_> = p.blocks.iter().filter(|block| block.continues).map(|block| block.text.as_str()).collect();
        assert_eq!(later, ["More", "Last"]);
    }

    #[test]
    fn a_vertical_tab_is_a_space() {
        let p = blocks("<ul><li>\u{b}</li><li>Two\u{b}words</li></ul>");
        assert_eq!(p.blocks.iter().map(|block| block.text.as_str()).collect::<Vec<_>>(), ["• Two words"]);
    }

    #[test]
    fn list_items_start_with_a_bullet_or_a_number() {
        let p = blocks("<ul><li>One</li><li><p><a href=\"x\">Two</a></p></li></ul><ol><li>First</li><li>Verse<sup>12</sup> <span style=\"display: none\">gone</span><span style=\"display: block\">Next line</span></li></ol>");
        let texts: Vec<_> = p.blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["• One", "• Two", "1. First", "2. Verse¹²\nNext line"]);
        assert_eq!(p.blocks[1].links[0].range, 4..7);
    }

    #[test]
    fn a_note_number_stays_raised_wherever_the_sheet_aligns_it() {
        let read = |css: &str| blocks_with(r#"<p>In 1905<sup><a class="n">12</a></sup> H<sub>2</sub>O<span class="up">3</span><span class="up off">4</span></p>"#, &Styles::parse(css), |name| name).blocks[0].text.clone();
        let up = ".up { vertical-align: super } .up.off { vertical-align: baseline }";
        for css in ["", "sub, sup { vertical-align: baseline; position: relative } sup { top: -0.5em }", "sup { vertical-align: text-top } sub { vertical-align: text-bottom }", "sup { vertical-align: 0.5em }", "a { vertical-align: baseline }"] {
            assert_eq!(read(&format!("{up} {css}")), "In 1905¹² H₂O³4", "{css}");
        }
        assert_eq!(read("sup { vertical-align: sub } sub { vertical-align: super }"), "In 1905₁₂ H²O34");
    }

    #[test]
    fn a_list_that_numbers_itself_gets_no_bullets() {
        let p = blocks("<ul><li>i. Rudy <i>wins</i>.</li><li>ii. Kelly wins.</li></ul><ol><li value=\"3\">Third</li><li>Fourth</li></ol><ul><li>A. is a letter</li><li>Plain</li></ul>");
        let items: Vec<_> = p.blocks.iter().map(|b| (b.text.as_str(), b.marker)).collect();
        assert_eq!(items, [("i. Rudy wins.", 3), ("ii. Kelly wins.", 4), ("3. Third", 3), ("4. Fourth", 3), ("• A. is a letter", 4), ("• Plain", 4)]);
        assert_eq!(p.blocks[0].marks, vec![Mark { range: 8..12, italic: true, bold: false }]);
    }

    #[test]
    fn a_list_inside_a_list_keeps_its_level() {
        for css in ["", "ol { padding-left: 40px } ul { margin-left: 2em }"] {
            let p = blocks_with("<p>One.</p><ol><li>Plan<ol><li>Collect<ul><li><p>Red</p><p>And blue.</p></li></ul></li><li>Sort</li></ol></li><li>Write</li></ol><p>Two.</p>", &Styles::parse(css), |name| name);
            let seen: Vec<_> = p.blocks.iter().map(|b| (b.text.as_str(), b.level)).collect();
            assert_eq!(seen, [("One.", 0), ("1. Plan", 0), ("1. Collect", 1), ("• Red", 2), ("And blue.", 2), ("2. Sort", 1), ("2. Write", 0), ("Two.", 0)]);
        }
    }

    #[test]
    fn a_list_has_the_markers_of_its_style() {
        let read = |css: &str, page: &str| blocks_with(page, &Styles::parse(css), |name| name).blocks.into_iter().map(|b| b.text).collect::<Vec<_>>();
        let items = "<li>One</li><li>Two</li>";
        for (tag, first, second) in [
            ("ol", "1. ", "2. "), ("ul", "• ", "• "), ("ol type='a'", "a. ", "b. "), ("ol type='A'", "A. ", "B. "), ("ol type='i'", "i. ", "ii. "), ("ol type='I'", "I. ", "II. "), ("ul type='Square'", "• ", "• "),
            ("ol style='list-style-type: lower-latin'", "a. ", "b. "), ("ol type='a' style='list-style: upper-roman inside'", "I. ", "II. "), ("ol style='list-style-type: lower-greek'", "α. ", "β. "), ("ul style='list-style: decimal'", "1. ", "2. "),
            ("ol style='list-style: inside'", "• ", "• "), ("ol style='list-style-type: hebrew'", "1. ", "2. "), ("ul style='list-style: none url(dot.png)'", "• ", "• "), ("ol style='list-style: none square'", "• ", "• "),
            ("ol style='list-style-type: none'", "", ""), ("ul style='list-style: none outside none'", "", ""), ("ul class='x'", "", ""), ("ul class='y'", "", ""), ("ul class='z'", "• ", "• "),
        ] {
            let name = &tag[..2];
            let css = ".x { list-style: none } .y li { display: block } .z li { display: block } ul.z li { display: list-item }";
            assert_eq!(read(css, &format!("<{tag}>{items}</{name}>")), [format!("{first}One"), format!("{second}Two")], "{tag}");
        }
        assert_eq!(read("ol, ul { list-style: none } ul ul { list-style: inherit }", "<ol><li>1 The Start<ul><li>a<ul><li>b</li></ul></li></ul></li><li>2 The Middle</li></ol>"), ["1 The Start", "a", "b", "2 The Middle"]);
        assert_eq!(read("ol.x { list-style: none }", "<ol class='x'><li>One<ol><li>a</li></ol></li></ol>"), ["One", "1. a"]);
        assert_eq!(read("", "<ol type='a'><li value='26'>One</li><li>Two</li><li value='703'>Three</li><li value='0'>Four</li></ol>"), ["z. One", "aa. Two", "aaa. Three", "0. Four"]);
        assert_eq!(read("", "<ol type='i'><li value='1994'>One</li><li type='1'>Two</li><li value='4000'>Three</li></ol>"), ["mcmxciv. One", "1995. Two", "4000. Three"]);
        assert_eq!(read("", "<ol><li value='9223372036854775807'>One</li><li>Two</li></ol>"), ["9223372036854775807. One", "9223372036854775807. Two"]);
        assert_eq!(read("", "<ol start='3'><li>One<ol><li>a</li></ol></li><li>Two</li></ol><ol type='a' start=' 4 '><li>Three</li></ol><ul start='4'><li type='1'>Four</li></ul>"), ["3. One", "1. a", "4. Two", "d. Three", "1. Four"]);
        assert_eq!(read("", "<ol start='-1'><li>One</li><li>Two</li><li value='7'>Three</li></ol><ol start='x'><li>Four</li></ol>"), ["-1. One", "0. Two", "7. Three", "1. Four"]);
        let spaced = |css: &str| blocks_with("<p>One</p><ul><li>Two</li><li>Three</li></ul><p>Four</p>", &Styles::parse(css), |name| name).blocks.iter().map(|b| b.spaced).collect::<Vec<_>>();
        assert_eq!((spaced("ul { list-style: none }"), spaced("ul { list-style: none; margin: 0 }")), (vec![false, true, false, true], vec![false; 4]));
        let own = blocks("<ol style='list-style: none'><li>i. <s>One</s></li><li>ii. Two</li></ol>").blocks;
        assert_eq!(own.iter().map(|b| (b.text.as_str(), b.marker)).collect::<Vec<_>>(), [("i. One", 3), ("ii. Two", 4)]);
        assert_eq!((own[0].struck.len(), &own[0].text[own[0].struck[0].clone()]), (1, "One"));
        let hung = "li { list-style: none; margin-left: 2em; text-indent: -2em }";
        assert_eq!(read(hung, "<ol><li>1. J. Smith</li><li>2. A. Jones</li></ol><ul><li>• a. One</li></ul>"), ["1. J. Smith", "2. A. Jones", "• a. One"]);
    }

    #[test]
    fn a_q_gets_its_marks() {
        let read = |page: &str| blocks_with(page, &Styles::parse(".none { quotes: none } .empty { quotes: '' '' }"), |name| name).blocks.into_iter().map(|b| b.text).collect::<Vec<_>>();
        for (page, texts) in [
            ("<p>He said <q>no</q> twice.</p>", &["He said “no” twice."][..]),
            ("<p><q>Go,</q> she said. <q>He told me <q>no</q>.</q></p>", &["“Go,” she said. “He told me ‘no’.”"]),
            ("<p><q><q>No</q> was all.</q></p>", &["“‘No’ was all.”"]),
            ("<p>He said “<q>no</q>” and <q>&ldquo;yes&rdquo;</q>.</p>", &["He said “no” and “yes”."]),
            ("<p class='none'>He said <q>no</q>.</p><p class='empty'>He said <q>no</q>.</p>", &["He said no.", "He said no."]),
            ("<p><q>»Nein«</q></p>", &["»Nein«"]),
            ("<p>He <q>left.</p><p>Then</p>", &["He “left.”", "Then"]),
            ("<div><q><p>One.</p><p>Two.</p></q><p>Three.</p></div>", &["“One.", "Two.”", "Three."]),
            ("<p>“<q>He said <q>no</q>.</q>”</p><ul><li><q><p>One.</p></q></li></ul>", &["“He said ‘no’.”", "• “One.”"]),
            ("<ul><li><q>No</q></li></ul><p>a<q/>b<span style='display: none'><q>c</q></span></p>", &["• “No”", "ab"]),
        ] {
            assert_eq!(read(page), texts, "{page}");
        }
        assert_eq!(blocks("<title><q>T</q></title><p>x</p>").title.as_deref(), Some("T"));
        assert_eq!(blocks("<p>So <q><i>it</i> is</q> <i>now</i></p>").blocks[0].marks, [Mark { range: 6..8, italic: true, bold: false }, Mark { range: 15..18, italic: true, bold: false }]);
    }

    #[test]
    fn struck_text_is_marked() {
        let read = |page: &str| {
            let block = blocks_with(page, &Styles::parse(".cut { text-decoration: underline line-through red } .none { text-decoration: none }"), |name| name).blocks.remove(0);
            block.struck.iter().map(|range| block.text[range.clone()].to_string()).collect::<Vec<_>>()
        };
        for page in ["<p>We <del>love</del> <s>hate</s> <strike>loathe</strike> it</p>", "<p>We <span class='cut'>love</span> <i style='text-decoration-line: line-through'>hate</i> <s><b class='none'>loathe</b></s> it</p>"] {
            assert_eq!(read(page), ["love", "hate", "loathe"], "{page}");
        }
        assert_eq!(read("<p>We <s></s><s class='none'>love</s> it</p>"), [""; 0]);
        assert_eq!(read("<ul><li><del>One.A <i>two</i></del></li></ul>"), ["One. A two"]);
        assert_eq!(blocks("<div><s><p>One</p><p>Two</p></s>x</div>").blocks.iter().map(|b| b.struck.iter().map(|range| range.len()).sum()).collect::<Vec<usize>>(), [3, 3, 0]);
    }

    #[test]
    fn an_old_kindle_file_lays_out_with_attributes() {
        let read = |page: &str| settled(read_with(page, &Styles::mobi7(), |name| name)).blocks;
        let body = r#"<p height="0pt" width="1em">A paragraph of ordinary text, which is long enough to be the usual text.</p>"#;
        let blocks = read(&format!(r#"{body}{body}<p height="2em" width="0pt">After the break.</p><p width="-20" height="0">Hung.</p><table width="100%" height="9em"><tr><td width="50%">Cell</td></tr></table>"#));
        assert_eq!(blocks.iter().map(|b| (b.spaced, b.unindented, b.hang)).collect::<Vec<_>>(), [(false, false, 0.0), (false, false, 0.0), (true, true, 0.0), (false, false, 1.25), (false, false, 0.0)]);
        assert!(blocks.iter().all(|b| b.kind == Kind::Para));
        for (page, aligns) in [
            ("<p align=center>Title<div>One</div><h2>Two</h2><ul><li>Three</ul>", &[Align::Center, Align::Start, Align::Start, Align::Start][..]),
            ("<p align=center>* * *<blockquote>One</blockquote><p>Two", &[Align::Center, Align::Start, Align::Start]),
            ("<div align=right><p align=center><i>Title<div>One</div><p>Two</i></div><p>Three", &[Align::Center, Align::End, Align::End, Align::Start]),
            ("<table><tr><td align=center><p align=right>One<div>Two</div></td><td>Three</table>", &[Align::End, Align::Center, Align::Start]),
        ] {
            assert_eq!(read(page).iter().map(|b| b.align).collect::<Vec<_>>(), aligns, "{page}");
        }
        assert_eq!(read("<p align=center><i>Title<div>One</div></i>Two").iter().map(|b| b.marks.len()).collect::<Vec<_>>(), [1, 1, 0]);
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
        let aligns = |page: &str| blocks(page).blocks.iter().map(|b| b.align).collect::<Vec<_>>();
        assert_eq!(aligns("<p align='Right'>a</p><center><p align='left'>b</p><p align='justify'>c</p><p align='top'>d</p></center>"), [Align::End, Align::Start, Align::Start, Align::Center]);
        assert_eq!(aligns("<table align='right'><tr><td>a</td><td align='right'>b</td></tr></table>"), [Align::Start, Align::End]);
        let body = "<p>A paragraph of ordinary text, which is long enough to be the usual text of the book.</p>";
        let kinds: Vec<_> = blocks(&format!("<p><big>One</big></p><p><big><big>Two</big></big></p>{body}<p><big>O</big>nce more.</p>")).blocks.iter().map(|b| b.kind).collect();
        assert_eq!(kinds, [Kind::Heading(3), Kind::Heading(2), Kind::Para, Kind::Para]);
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
    fn a_closed_div_leaves_the_close_tag_to_the_div_around_it() {
        let page = r#"<div style="text-align: center">Title<div class="clear"/></div><p>Body</p>"#;
        for p in [blocks(page), read_with_embedded(page, &Styles::default())] {
            let seen: Vec<_> = p.blocks.iter().map(|b| (b.text.as_str(), b.align)).collect();
            assert_eq!(seen, [("Title", Align::Center), ("Body", Align::Start)]);
        }
    }

    #[test]
    fn an_id_points_at_the_block_of_its_own_tag() {
        let page = r#"<div>See it.<img id="fig" src="a.png"/>Intro<h3 id="head">Section</h3></div><p id="a">one<p id="b">two <i id="in">three</i></p><div>four<p id="end"></p></div>"#;
        let anchors = blocks(page).anchors;
        for (id, block) in [("fig", 1), ("head", 3), ("a", 4), ("b", 5), ("in", 5), ("end", 7)] {
            assert_eq!(anchors[id], block, "{id}");
        }
        let named = blocks(r#"<p>One</p><p><a id="" name="x"></a>Two<div id=""></div></p>"#);
        assert_eq!(named.anchors, HashMap::from([("x".to_string(), 1)]));
    }

    #[test]
    fn a_formula_stays_in_its_line() {
        let read = |math: &str| blocks(&format!("<p>So {math} holds.</p>")).blocks.iter().map(|b| b.text.clone()).collect::<Vec<_>>();
        assert_eq!(read(r#"<math alttext="v &lt; 1" display="inline"><mi>v</mi></math>"#), ["So v < 1 holds."]);
        assert_eq!(read(r#"<math display="block"><mi>E</mi><mo>=</mo><mn>1</mn></math>"#), ["So", "E=1", "holds."]);
        for (part, line) in [
            ("<svg><path/></svg>", "So holds."),
            ("<svg:svg><svg:text>no</svg:text></svg:svg>", "So holds."),
            ("<epub:switch><epub:case><math><mi>x</mi></math></epub:case><epub:default>x</epub:default></epub:switch>", "So x holds."),
            (r#"<math alttext="$x^2$"><msup><mi>x</mi><mn>2</mn></msup></math>"#, "So x² holds."),
        ] {
            assert_eq!(read(part), [line]);
        }
        for (math, line) in [
            ("<msup><mi>c</mi><mn>2</mn></msup>", "c²"),
            ("<msubsup><mi>x</mi><mi>i</mi><mrow><mo>−</mo><mn>1</mn></mrow></msubsup><mi>y</mi>", "x_i⁻¹ y"),
            ("<munderover><mo>∑</mo><mrow><mi>i</mi><mo>=</mo><mn>1</mn></mrow><mi>n</mi></munderover><mi>i</mi>", "∑_(i=1)^n i"),
            ("<mn>1</mn><mfrac><mn>1</mn><mn>2</mn></mfrac>", "1 1/2"),
            ("<mfrac><mrow><mi>a</mi><mo>+</mo><mi>b</mi></mrow><msqrt><mn>2</mn><mi>a</mi></msqrt></mfrac>", "(a+b)/(√(2a))"),
            ("<mi>f</mi><mo>&#x2061;</mo><mfenced><mi>x</mi><mi>y</mi></mfenced><mtext> if </mtext><mi>sin</mi><mo>&#x2061;</mo><mi>x</mi>", "f(x,y) if sin x"),
            ("<mfenced open='|' close='|'><mi>x</mi></mfenced><mfenced open='[' separators=' ; '><mi>a</mi><mi>b</mi></mfenced>", "|x|[a;b)"),
            ("<mfrac linethickness='0pt'><mi>n</mi><mi>k</mi></mfrac><mo>,</mo><mfrac><mn>1</mn><mn>2</mn></mfrac><mi>x</mi>", "n k,1/2 x"),
            ("<semantics><mi>v</mi><annotation>\\vec v</annotation></semantics>", "v"),
        ] {
            let line = [format!("So {line} holds.")];
            assert_eq!(read(&format!("<math>{math}</math>")), line);
            assert_eq!(read(&format!(r#"<math alttext="{{\alpha}}">{math}</math>"#)), line);
            assert_eq!(read(&format!("<m:math>{}</m:math>", math.replace("</", "\0").replace('<', "<m:").replace('\0', "</m:"))), line);
        }
        for shape in ["<math display='block'><mi>x</mi></math>", "<svg style='display: block'><path/></svg>"] {
            let page = blocks(&format!("<p>One {shape} two</p><p>Three</p>")).blocks;
            assert_eq!(page.iter().filter(|b| b.text != "x").map(|b| b.text.as_str()).collect::<Vec<_>>(), ["One", "two", "Three"], "{shape}");
            assert!(page.iter().all(|b| b.paragraph), "{shape}");
        }
        assert_eq!(blocks("<p>A <math><mi>x</p><p>B</p>").blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["A x", "B"]);
    }

    #[test]
    fn a_closed_link_or_anchor_leaves_the_text_after_it_alone() {
        let links = |page: &str| blocks(page).blocks.iter().flat_map(|b| b.links.iter().map(|l| (b.text[l.range.clone()].to_string(), l.href.clone())).collect::<Vec<_>>()).collect::<Vec<_>>();
        assert_eq!(links(r#"<p><a href="http://x.org/"/>One.</p><p>Two.</p>"#), []);
        assert_eq!(links(r##"<p><a href="#n">note <a id="r"/>12</a> text</p>"##), [("note 12".to_string(), "#n".to_string())]);
        assert_eq!(links("<p><a href=http://x.org/>Site</a> text</p>"), [("Site".to_string(), "http://x.org/".to_string())]);
    }

    #[test]
    fn a_hidden_rule_or_picture_leaves_no_block() {
        let styles = Styles::parse(".x hr.cut, .no { display: none } .w { width: 100% } .n { width: 20% }");
        let page = r#"<div class="x"><p>a</p><hr class="cut"/><p>b</p><hr style="display: none"/><hr/><p>c<img class="no" src="1"/>d<img style="display: none" src="2"/>e</p></div>"#;
        let seen: Vec<_> = blocks_with(page, &styles, |name| name).blocks.into_iter().map(|b| (b.kind, b.text)).collect();
        assert_eq!(seen, [(Kind::Para, "a".into()), (Kind::Para, "b".into()), (Kind::Break, String::new()), (Kind::Para, "cde".into())]);
        for (img, wide) in [("style='width: 100%'", true), ("width='100%'", true), ("class='w'", true), ("class='w' style='width: 20%'", false), ("class='n' width='100%'", false), ("", false)] {
            assert_eq!(blocks_with(&format!("<img src='a' {img}/>"), &styles, |name| name).blocks[0].wide, wide, "{img}");
        }
    }

    #[test]
    fn a_block_shown_inline_stays_in_its_line() {
        let read = |css: &str, page: &str| blocks_with(page, &Styles::parse(css), |name| name).blocks.into_iter().map(|b| (b.kind, b.text)).collect::<Vec<_>>();
        let para = |text: &str| (Kind::Para, text.to_string());
        let run_in = "<div><h4>Run in.</h4><p> Then text.</p></div>";
        assert_eq!(read("h4, p { display: inline }", run_in), [para("Run in. Then text.")]);
        assert_eq!(blocks_with(run_in, &Styles::parse("h4, p { display: inline }"), |name| name).blocks[0].marks, [Mark { range: 0..7, italic: false, bold: true }]);
        assert_eq!(read("h4 { display: inline }", run_in), [para("Run in."), para("Then text.")]);
        for css in ["h4, p { display: inline-block }", "h4, p { display: inline; float: left }"] {
            assert_eq!(read(css, run_in), [(Kind::Heading(4), "Run in.".into()), para("Then text.")], "{css}");
        }
        assert!(blocks_with(run_in, &Styles::parse("h4, p { display: inline }"), |name| name).blocks[0].paragraph);
        assert_eq!(read("dt, dd { display: inline } dd:after { content: '\\A'; white-space: pre }", "<dl><dt>a</dt><dd>b</dd><dt>c</dt><dd>d</dd></dl>"), ["a", "b", "c", "d"].map(para));
        assert_eq!(read("li { display: inline }", "<ul><li>a</li><li>b</li> <li>c</li></ul><p>d</p>"), [para("a b c"), para("d")]);
    }

    #[test]
    fn an_element_with_no_close_tag_ends_where_the_next_one_starts() {
        let styles = Styles::parse("li, td, dd { margin-left: .5em; font-size: .9em } tbody td { font-style: italic }");
        let body = "<p>A paragraph of ordinary text, which is long enough to be the usual text of the book.</p>";
        for (open, closed) in [
            ("<ul><li>a<li>b<li>c</ul>", "<ul><li>a</li><li>b</li><li>c</li></ul>"),
            ("<ol><li>a<ol><li>b<li>c</ol><li>d</ol>", "<ol><li>a<ol><li>b</li><li>c</li></ol></li><li>d</li></ol>"),
            ("<dl><dt>a<dd>b<dd>c<dt>d<dd>e</dl>", "<dl><dt>a</dt><dd>b</dd><dd>c</dd><dt>d</dt><dd>e</dd></dl>"),
            ("<table><tbody><tr><td>a<td>b<tr><td>c<table><tr><td>d</table><td>e<tfoot><tr><td>f</table>", "<table><tbody><tr><td>a</td><td>b</td></tr><tr><td>c<table><tr><td>d</td></tr></table></td><td>e</td></tr></tbody><tfoot><tr><td>f</td></tr></tfoot></table>"),
        ] {
            let read = |list: &str| blocks_with(&format!("{body}{list}{body}"), &styles, |name| name).blocks;
            assert_eq!(read(open), read(closed), "{open}");
        }
        let texts: Vec<_> = blocks("<ol><li/><li>x</li><li/></ol><p>y</p>").blocks.into_iter().map(|b| b.text).collect();
        assert_eq!(texts, ["2. x", "y"]);
        for list in ["<ol><li>a<li></ol>", "<div><ol><li>a</li><li></div>", "<ol><li>a<ol><li></ol></ol>"] {
            assert_eq!(blocks(&format!("{list}<h2>Next</h2>")).blocks[1], blocks("<p>a</p><h2>Next</h2>").blocks[1], "{list}");
        }
    }

    #[test]
    fn entities_read_as_in_a_browser() {
        for (raw, text, value) in [
            ("&#147;Don&#146;t&#x94; &#151; he said&#133;", "“Don’t” — he said…", "“Don’t” — he said…"),
            ("&#8220;x&#8221 &#xe9t&#129;", "“x” ét\u{81}", "“x” ét\u{81}"),
            ("Smith &amp Sons, caf&eacute au lait&nbsp", "Smith & Sons, café au lait\u{a0}", "Smith & Sons, café au lait\u{a0}"),
            ("&eacutet&eacute;, &notit; &notin; &copy2", "été, ¬it; ∉ ©2", "&eacutet\u{e9}, &notit; ∉ &copy2"),
            ("?a=1&copy=2&section=3&amp;x&lt", "?a=1&copy=2&section=3&x<", "?a=1&copy=2&section=3&x<"),
            ("&amp;nbsp &amp;#146;", "&nbsp &#146;", "&nbsp &#146;"),
            ("R&D && &; &# &#; &#x; &#0; &#1; &#99999999999; &hellip &é&", "R&D && &; &# &#; &#x; &#0; &#1; &#99999999999; &hellip &é&", "R&D && &; &# &#; &#x; &#0; &#1; &#99999999999; &hellip &é&"),
        ] {
            assert_eq!((decoded(raw).as_ref(), decode_attr(raw).as_deref()), (text, Some(value)), "{raw}");
        }
        let p = blocks("<title>Bob&#146;s</title><p>Wait&#133;what</p><p>&nbsp</p><p>x</p>");
        assert_eq!((p.title.as_deref(), p.blocks.len(), p.blocks[0].text.as_str()), (Some("Bob’s"), 2, "Wait…what"));
    }

    #[test]
    fn a_hidden_element_does_not_show() {
        let read = |css: &str, page: &str| blocks_with(page, &Styles::parse(css), |name| name).blocks.into_iter().map(|b| b.text).collect::<Vec<_>>();
        for attr in ["hidden", "hidden=''", "class='x' HIDDEN='hidden'"] {
            let page = format!("<p>a</p><nav {attr}><h2>Pages</h2><ol><li>1</li></ol></nav><p>b<span {attr}>c</span><img src='x' {attr}/></p><hr {attr}/><ol><li {attr}>d</li><li>e</li></ol>");
            assert_eq!(read("", &page), ["a", "b", "1. e"], "{attr}");
        }
        let nav = "<nav hidden><p>a</p></nav><p>b</p>";
        assert_eq!(read("nav { display: block }", nav), ["a", "b"]);
        assert_eq!(read("nav[hidden] { display: none } nav { display: block }", nav), ["b"]);
        assert_eq!(read("[hidden] { display: none } nav { display: block }", "<nav class='x' hidden/><nav><p>a</p></nav><p>b</p>"), ["a", "b"]);
    }

    #[test]
    fn the_reading_of_a_word_stays_out_of_the_text() {
        for page in [
            "これは<ruby>漢字<rt>かんじ</rt></ruby>を読む。",
            "これは<ruby>漢字<rp>(</rp><rt>かんじ</rt><rp>)</rp></ruby>を読む。",
            "これは<ruby>漢<rt>かん</rt>字<rt>じ</rt></ruby>を読む。",
            "これは<ruby>漢<rp>(<rt>かん<rp>)<rb>字<rt>じ</ruby>を読む。",
            "これは<ruby><rb>漢</rb><rb>字</rb><rtc><rt>かん</rt> <rt>じ</rt></rtc></ruby>を読む。",
            "これは漢字を読む。<ruby><rt>かん<p></p>",
        ] {
            let p = blocks_with(&format!("<p>{page}</p><p>次</p>"), &Styles::parse("rt { display: block }"), |name| name);
            assert_eq!(p.blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["これは漢字を読む。", "次"], "{page}");
        }
    }

    #[test]
    fn a_tag_closed_out_of_order_keeps_the_block_in_it() {
        let read = |page: &str| {
            let block = blocks(page).blocks.remove(0);
            (block.kind, block.align, block.marks.iter().map(|mark| block.text[mark.range.clone()].to_string()).collect::<Vec<_>>())
        };
        assert_eq!(read("<b><p align='center'>Title</b> more</p>"), (Kind::Para, Align::Center, vec!["Title".into()]));
        assert_eq!(read("<b><i><center>One</b> two</i> three</center>"), (Kind::Para, Align::Center, vec!["One".into(), " two".into()]));
        assert_eq!(read("<i><blockquote>said one</i> then two</blockquote>"), (Kind::Quote, Align::Start, vec!["said one".into()]));
        assert_eq!(read("<p align='center'><span><p>Title</p></span></p>"), (Kind::Para, Align::Center, vec![]));
        let quoted = blocks("<q><p>One.</p><p>Two.</q> Three.</p><p>Four.</p>").blocks;
        assert_eq!(quoted.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["“One.", "Two.” Three.", "Four."]);
        for open in ["<svg>", "<title>", "<ruby><rt>"] {
            assert_eq!(blocks(&format!("<b><p>One {open}</b>two</p>")).blocks[0].text, "One two", "{open}");
        }
        let styled = |page: &str| blocks_with(page, &Styles::parse("p { margin-left: .5em }"), |name| name).blocks;
        assert_eq!(styled("<i><p>One</i><i><p>Two</i><i><p>Three</i>"), styled("<i><p>One</p></i><i><p>Two</p></i><i><p>Three</p></i>"));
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
        let p = blocks(r#"<p><font size="+2147483645">big</font></p>"#);
        assert_eq!(p.blocks[0].text, "big");

        assert_eq!(blocks(r#"<p style="display:none">secret<p>shown</p>"#).blocks[0].text, "shown");
        assert_eq!(blocks("<div><blockquote>a</div><p>plain</p>").blocks[1].kind, Kind::Para);
        assert_eq!(blocks("<blockquote/><p>plain</p>").blocks[0].kind, Kind::Para);
        assert_eq!(blocks("<div><svg></div><p>kept</p>").blocks[0].text, "kept");
        let title_empty = blocks("<title/><p>body</p>");
        assert_eq!(title_empty.blocks[0].text, "body");
        assert_eq!(title_empty.title, None);

        assert_eq!(blocks(r#"<html><head><script src="a.js"/></head><body><p>Hello</p></body></html>"#).blocks[0].text, "Hello");
        for page in ["<head><title>T</title><body><p>Text</p></body>", "<html><head><title>T<body>Text", "<head><title>T</title><p>Text</p>", "<head><title>T</title><b>Text</b>", "<head><title>T</title><noscript><p>No</p></noscript></head><p>Text</p>"] {
            let p = blocks(page);
            assert_eq!((p.title.as_deref(), p.blocks.len(), p.blocks[0].text.as_str()), (Some("T"), 1, "Text"), "{page}");
        }
        assert!(embedded(r#"<style type="text/css"/><p>Hello</p>"#).trim().is_empty());

        let shrink = r#"<span style="font-size:0.5em">"#.repeat(160);
        let grow = r#"<span style="font-size:2em">"#.repeat(160);
        let close = "</span>".repeat(160);
        let small = blocks(&format!("<p>{shrink}Long body paragraph dominating the median size.{close}</p><p>{shrink}<span style=\"font-size:2em\">Subhead</span>{close}</p>"));
        assert_eq!(small.blocks[1].kind, Kind::Heading(2));
        let large = blocks(&format!("<p>{grow}Long body paragraph dominating the median size.{close}</p><p>{grow}<span style=\"font-size:0.5em\">Caption note</span>{close}</p>"));
        assert!(large.blocks[1].small);
        assert!(length("NaNem").is_none());
        assert!(length("1e38in").is_none());

        let img = blocks(r#"<p>before<img src="recindex:1"/>after</p>"#);
        assert!(img.ends.windows(2).all(|w| w[0] <= w[1]), "unsorted ends: {:?}", img.ends);

        let quoted = blocks("<p>“Hello”<i>World</i></p>");
        assert_eq!(quoted.blocks[0].text, "“Hello” World");
        assert_eq!(&quoted.blocks[0].text[quoted.blocks[0].marks[0].range.clone()], "World");
    }
}
