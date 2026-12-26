use super::html::{self, Token};
use super::{Book, Chapter, ImageStore, Meta, place_of, read_parts, unread, year};
use crate::hash::FastMap;
use base64::Engine;
use base64::alphabet::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use std::borrow::Cow;

pub fn read(bytes: &[u8]) -> Result<Book, String> {
    let (source, binaries) = split(bytes);
    if !source.contains("<FictionBook") {
        return Err("Not a FictionBook file.".into());
    }
    let (meta, covers) = metadata(&source);
    let secs = sections(&source);
    let verse = html::Styles::parse("poem, stanza { margin: 1em 0; text-indent: 0 }");
    let parse_section = |section: &&str| {
        let mut parsed = html::read_fb2(section, &verse, html_name);
        let mut usual = html::usual([&parsed]);
        // In a section of short stanzas, the space between them is not the usual space between lines.
        if parsed.blocks.iter().any(|block| block.unindented) {
            usual.above = 0.0;
        }
        parsed.settle(&usual);
        parsed
    };
    let cover = covers.iter().find_map(|id| picture(bytes, &binaries, id));
    let mut book = Book { meta, cover, images: ImageStore::fb2(binaries), indented: true, ..Book::default() };
    let mut ids = FastMap::default();
    let mut sections = Vec::new();
    for parsed in read_parts(&secs, parse_section) {
        let parsed = parsed.unwrap_or_else(unread);
        ids.extend(parsed.anchors.into_iter().map(|(id, block)| (id, (book.chapters.len(), block))));
        if parsed.blocks.is_empty() {
            continue;
        }
        sections.push(parsed.sections);
        book.chapters.push(Chapter { title: String::new(), blocks: parsed.blocks });
    }
    let lengths: Vec<usize> = book.chapters.iter().map(|chapter| chapter.blocks.len()).collect();
    for link in book.chapters.iter_mut().flat_map(|c| &mut c.blocks).flat_map(|b| &mut b.links) {
        link.to = link.href.strip_prefix('#').and_then(|id| ids.get(id)).and_then(|&(chapter, block)| place_of(&lengths, chapter, block));
    }
    book.toc = book.headings();
    for entry in &mut book.toc {
        entry.depth = sections[entry.chapter][entry.block];
    }
    Ok(book)
}

fn html_name(name: &str) -> &str {
    match name {
        "title" => "hgroup",
        "emphasis" => "i",
        "strong" => "b",
        "strikethrough" => "s",
        "subtitle" => "h3",
        "v" | "text-author" | "annotation" => "p",
        "epigraph" | "cite" => "blockquote",
        "empty-line" => "hr",
        name => name,
    }
}

pub fn image(file: &std::path::Path, name: &str) -> Option<Vec<u8>> {
    let id = name.strip_prefix('#')?;
    let bytes = std::fs::read(file).ok()?;
    picture(&bytes, &split(&bytes).1, id)
}

/// A file that was cut off can end before its last picture does.
fn picture(bytes: &[u8], binaries: &Binaries, id: &str) -> Option<Vec<u8>> {
    let &(start, len) = binaries.get(id)?;
    decode_base64(bytes.get(start as usize..start as usize + len)?).filter(|picture| !picture.is_empty())
}

/// Some files leave out the `=` signs at the end.
const BASE64: GeneralPurpose = GeneralPurpose::new(&STANDARD, GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent).with_decode_allow_trailing_bits(true));

/// Reads base64 with spaces in it, or with the zero bytes that UTF-16 puts between the letters.
pub(super) fn decode_base64(raw: &[u8]) -> Option<Vec<u8>> {
    let mut packed = Vec::with_capacity(raw.len());
    packed.extend(raw.iter().copied().filter(|b| *b > b' '));
    BASE64.decode(&packed).ok()
}

type Binaries = FastMap<String, (u64, usize)>;

/// The text of a file up to the first picture after its body starts, and where the base64 of each picture is in the file.
fn split(bytes: &[u8]) -> (Cow<'_, str>, Binaries) {
    if let Some((encoding, mark)) = encoding_rs::Encoding::for_bom(bytes).filter(|(encoding, _)| *encoding != encoding_rs::UTF_8) {
        let mut text = encoding.decode_without_bom_handling(&bytes[mark..]).0.into_owned();
        let mut binaries = binary_offsets(text.as_bytes(), encoding_rs::UTF_8, 0);
        let mut found: Vec<_> = binaries.values_mut().collect();
        found.sort_unstable();
        let (mut past, mut at) = (0, mark as u64);
        for (start, len) in found {
            at += 2 * text[past..*start as usize].encode_utf16().count() as u64;
            past = *start as usize;
            (*start, *len) = (at, 2 * *len);
        }
        text.truncate(text_end(text.as_bytes()));
        return (Cow::Owned(text), binaries);
    }
    let (text, encoding) = decode(&bytes[..text_end(bytes)]);
    (text, binary_offsets(bytes, encoding, 0))
}

fn text_end(bytes: &[u8]) -> usize {
    let body = html::find_ascii_ci(bytes, b"<body").unwrap_or(0);
    html::find_ascii_ci(&bytes[body..], b"<binary").map_or(bytes.len(), |at| body + at)
}

fn binary_offsets(bytes: &[u8], encoding: &'static encoding_rs::Encoding, mut pos: usize) -> Binaries {
    let mut out = FastMap::default();
    let needle = b"<binary";
    let close = b"</binary";
    while pos + needle.len() < bytes.len() {
        let Some(rel) = html::find_ascii_ci(&bytes[pos..], needle) else { break };
        let tag_start = pos + rel;
        let end = html::tag_end(&bytes[tag_start..]);
        if bytes.get(tag_start + end.saturating_sub(1)) != Some(&b'>') {
            break;
        }
        let header_end = tag_start + end;
        let header = encoding.decode_without_bom_handling(&bytes[tag_start..header_end]).0;
        let (id, empty) = match html::tokens(&header).next() {
            Some(Token::Tag(tag)) => (tag.attr("id"), tag.empty),
            _ => (None, false),
        };
        if empty {
            pos = header_end;
            continue;
        }
        let body_len = html::find_ascii_ci(&bytes[header_end..], close).unwrap_or(bytes.len() - header_end);
        if let Some(id) = id {
            out.insert(id, (header_end as u64, body_len));
        }
        pos = header_end + body_len;
    }
    out
}

/// The text of a file and its encoding. The bytes count for more than the name of the encoding, which is often out of date.
pub(super) fn decode(bytes: &[u8]) -> (Cow<'_, str>, &'static encoding_rs::Encoding) {
    let named = encoding_of(bytes);
    if named.is_ascii_compatible()
        && let Ok(text) = std::str::from_utf8(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes))
    {
        return (Cow::Borrowed(text), encoding_rs::UTF_8);
    }
    // A few bad bytes do not make a UTF-8 file one of another encoding.
    let damaged = || {
        let start = encoding_rs::UTF_8.decode(&bytes[..bytes.len().min(65536)]).0;
        2 * start.matches('\u{fffd}').count() < start.chars().filter(|c| !c.is_ascii()).count()
    };
    let encoding = if named.is_ascii_compatible() && damaged() { encoding_rs::UTF_8 } else { named };
    (encoding.decode(bytes).0, encoding)
}

/// The encoding that the XML declaration names, or the `<meta>` tag of an old page.
fn encoding_of(bytes: &[u8]) -> &'static encoding_rs::Encoding {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]).to_ascii_lowercase();
    let label = |name: &str| {
        let value = head.split_once(name)?.1.trim_start().strip_prefix('=')?;
        value.trim_start().trim_start_matches(['"', '\'']).split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ';' | '/' | '?' | '>')).next()
    };
    // A label that can be read as ASCII is not in UTF-16.
    label("encoding").or_else(|| label("charset")).and_then(|name| encoding_rs::Encoding::for_label(name.as_bytes())).map_or(encoding_rs::UTF_8, |named| named.output_encoding())
}

fn metadata(source: &str) -> (Meta, Vec<String>) {
    let mut meta = Meta::default();
    let mut covers = Vec::new();
    let mut path: Vec<String> = Vec::new();
    let mut person = [String::new(), String::new(), String::new()];
    let mut nickname = String::new();
    for token in html::fb2_tokens(source) {
        if let Token::Tag(tag) = &token
            && let name = html_name(&tag.name)
            && (matches!(name, "br" | "hr") || html::is_block(name))
        {
            meta.description.push(' ');
        }
        match token {
            Token::Tag(tag) if tag.close => {
                if matches!(tag.name.as_ref(), "author" | "translator") && path.iter().any(|p| p == "title-info") {
                    let mut name = person.iter().filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join(" ");
                    let nickname = std::mem::take(&mut nickname);
                    if name.is_empty() {
                        name = nickname;
                    }
                    let field = if tag.name == "author" { &mut meta.author } else { &mut meta.translator };
                    if !name.is_empty() {
                        *field = if field.is_empty() { name } else { format!("{field}, {name}") };
                    }
                    person = Default::default();
                }
                if let Some(at) = path.iter().rposition(|p| p.as_str() == tag.name.as_ref()) {
                    path.truncate(at);
                }
                if tag.name == "description" {
                    break;
                }
            }
            Token::Tag(tag) => {
                let inside = path.iter().any(|p| p == "title-info");
                if inside && tag.name == "sequence" && meta.series.is_empty() {
                    meta.series = tag.attr("name").unwrap_or_default();
                    meta.series_index = tag.attr("number").and_then(|n| n.parse::<f64>().ok()).filter(|n| n.is_finite()).unwrap_or(0.0);
                }
                if inside && tag.name == "date" && !path.iter().any(|p| p == "annotation") {
                    meta.published = year(&tag.attr("value").unwrap_or_default());
                }
                if inside && tag.name == "image" && path.iter().any(|p| p == "coverpage") {
                    covers.extend(tag.xlink().map(|h| h.trim_start_matches('#').to_string()));
                }
                if !tag.empty {
                    path.push(tag.name.into_owned());
                }
            }
            Token::Text(raw) | Token::Literal(raw) => {
                let text = html::decoded(raw);
                let value = html::squash(&text);
                let described = path.iter().any(|p| p == "annotation");
                if (value.is_empty() && !described) || !path.iter().any(|p| p == "title-info") {
                    continue;
                }
                let parent = path.iter().rev().nth(1).map(String::as_str);
                match (path.last().map(String::as_str), parent) {
                    (Some("book-title"), _) => meta.title = value,
                    (Some("first-name"), Some("author" | "translator")) => person[0] = value,
                    (Some("middle-name"), Some("author" | "translator")) => person[1] = value,
                    (Some("last-name"), Some("author" | "translator")) => person[2] = value,
                    (Some("nickname"), Some("author" | "translator")) => nickname = value,
                    (Some("genre"), _) => meta.tags.push(value.replace('_', " ")),
                    (Some("lang"), _) => meta.language = value,
                    (Some("date"), _) if !described && !year(&value).is_empty() => meta.published = year(&value),
                    _ if described => meta.description.push_str(&text),
                    _ => {}
                }
            }
        }
    }
    meta.description = html::squash(&meta.description);
    (meta, covers)
}

/// The first body in parts that each end with a top-level section. Text outside the sections goes with the next one,
/// and a section that does not close goes to the end of the body.
fn sections(source: &str) -> Vec<&str> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let (mut start, mut end, mut depth, mut pos) = (None, len, 0usize, 0usize);
    while pos < len {
        let Some(rel) = html::find_byte(&bytes[pos..], b'<') else { break };
        let tag_at = pos + rel;
        let rest = &bytes[tag_at..];
        if rest.len() >= 4 && rest[1] == b'!' {
            if rest.starts_with(b"<!--") {
                pos = tag_at + source[tag_at..].find("-->").map_or(rest.len(), |i| i + 3);
                continue;
            }
            if rest.starts_with(b"<![CDATA[") {
                pos = tag_at + source[tag_at + 9..].find("]]>").map_or(rest.len(), |i| 9 + i + 3);
                continue;
            }
        }
        let Some(&next) = rest.get(1) else { break };
        let (close, name_off) = if next == b'/' { (true, 2usize) } else { (false, 1usize) };
        let first = rest.get(name_off).copied().unwrap_or(0);
        if matches!(first, b'b' | b'B')
            && rest.len() >= name_off + 4
            && rest[name_off..name_off + 4].eq_ignore_ascii_case(b"body")
            && is_tag_delim(rest.get(name_off + 4).copied())
        {
            if !close {
                start.get_or_insert(tag_at);
            } else if start.is_some() {
                end = tag_at;
                break;
            }
            pos = tag_at + html::tag_end(rest);
        } else if matches!(first, b's' | b'S')
            && rest.len() >= name_off + 7
            && rest[name_off..name_off + 7].eq_ignore_ascii_case(b"section")
            && is_tag_delim(rest.get(name_off + 7).copied())
        {
            pos = tag_at + html::tag_end(rest);
            if !close && start.is_some() {
                let inner = &source[tag_at + 1..pos].trim_end_matches('>');
                if !inner.trim_end().ends_with('/') {
                    depth += 1;
                }
            } else if close && depth > 0 {
                depth -= 1;
                if depth == 0 {
                    out.extend(start.replace(pos).map(|from| &source[from..tag_at]));
                }
            }
        } else {
            pos = tag_at + 1;
        }
    }
    out.extend(start.map(|from| &source[from..end]));
    out
}

#[inline]
fn is_tag_delim(byte: Option<u8>) -> bool {
    match byte {
        None => true,
        Some(b) => b == b'>' || b == b'/' || b.is_ascii_whitespace(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::Kind;

    const BOOK: &str = r##"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns:l="http://www.w3.org/1999/xlink"><description><title-info>
<genre>sea_story</genre><author><first-name>Joseph</first-name><last-name>Conrad</last-name></author>
<book-title>Heart of Darkness</book-title><annotation><p>A voyage up the Congo.</p></annotation>
<coverpage><image l:href="#cover.jpg"/></coverpage><lang>en</lang><sequence name="Marlow" number="2"/>
</title-info><document-info><author><first-name>Someone</first-name></author></document-info></description>
<body><section><title><p>I</p><p>The Nellie</p></title><p>The <emphasis>Nellie</emphasis>, a cruising yawl.</p>
<section><title><p>Inner</p></title><p>Deeper.</p></section></section>
<section><p>Second part.</p><empty-line/><p>After.</p></section></body>
<body name="notes"><section><p>A note.</p></section></body>
<binary id="cover.jpg" content-type="image/jpeg">aGVsbG8=</binary></FictionBook>"##;

    #[test]
    fn reads_metadata_sections_and_cover() {
        let book = read(BOOK.as_bytes()).unwrap();
        assert_eq!(book.meta.title, "Heart of Darkness");
        assert_eq!(book.meta.author, "Joseph Conrad");
        assert_eq!(book.meta.description, "A voyage up the Congo.");
        assert_eq!((book.meta.series.as_str(), book.meta.series_index), ("Marlow", 2.0));
        assert_eq!(book.meta.tags, ["sea story"]);
        assert_eq!(book.cover.as_deref(), Some(b"hello".as_slice()));
        assert_eq!(book.chapters.len(), 2);
        let first = &book.chapters[0].blocks;
        assert_eq!((first[0].kind, first[0].text.as_str()), (Kind::Heading(2), "I\nThe Nellie"));
        assert_eq!(first[1].text, "The Nellie, a cruising yawl.");
        assert!(first[1].marks[0].italic);
        assert_eq!(first[2].text, "Inner");
        assert_eq!(book.chapters[1].blocks[1].kind, Kind::Break);
    }

    #[test]
    fn a_named_style_keeps_its_words() {
        let source = r#"<FictionBook><description><title-info><annotation><p>About <style name="title">War and Peace</style> here.</p></annotation></title-info></description>
            <body><section><p>He read <style name="title">War <emphasis>and</emphasis> Peace</style> twice.</p></section></body></FictionBook>"#;
        let book = read(source.as_bytes()).unwrap();
        assert_eq!(book.meta.description, "About War and Peace here.");
        let line = &book.chapters[0].blocks[0];
        assert_eq!((line.text.as_str(), line.marks[0].range.clone()), ("He read War and Peace twice.", 12..15));
    }

    #[test]
    fn an_id_after_the_last_text_of_a_section_leads_to_the_next_section() {
        let source = r##"<FictionBook><body><section><p><a l:href="#next">On</a> <a l:href="#end">Last</a> <a l:href="#bare">Bare</a></p><p id="next"/></section><section id="bare"></section><section><p>One</p><p>Two</p><p id="end"/></section></body></FictionBook>"##;
        let to: Vec<_> = read(source.as_bytes()).unwrap().chapters[0].blocks[0].links.iter().map(|link| link.to).collect();
        assert_eq!(to, [Some((1, 0)), Some((1, 1)), Some((1, 0))]);
    }

    #[test]
    fn decodes_windows_1251() {
        for equals in ["=", " = ", " =", "= "] {
            let xml = format!("<?xml version=\"1.0\" encoding{equals}\"windows-1251\"?><FictionBook><description><title-info><book-title>Анна Каренина</book-title></title-info></description><body><section><p>Все счастливые семьи</p></section></body></FictionBook>");
            let (bytes, _, _) = encoding_rs::WINDOWS_1251.encode(&xml);
            let book = read(&bytes).unwrap();
            assert_eq!(book.meta.title, "Анна Каренина");
            assert_eq!(book.chapters[0].blocks[0].text, "Все счастливые семьи");
        }
    }

    #[test]
    fn a_utf_8_file_opens_with_its_cover_if_it_names_another_encoding() {
        for name in ["utf-16", "UTF-16LE", "unicode", "windows-1251", "nonsense"] {
            for mark in ["", "\u{feff}"] {
                let xml = format!("{mark}<?xml version=\"1.0\" encoding=\"{name}\"?><FictionBook><description><title-info><book-title>Книга</book-title><coverpage><image href=\"#обложка\"/></coverpage></title-info></description><body><p>Текст</p></body><binary id=\"обложка\">aGVsbG8=</binary></FictionBook>");
                let book = read(xml.as_bytes()).unwrap();
                assert_eq!((book.meta.title.as_str(), book.cover.as_deref()), ("Книга", Some(b"hello".as_slice())), "{name}");
            }
        }
    }

    #[test]
    fn finds_the_pictures_of_a_utf_16_file() {
        let xml = "\u{feff}<?xml version=\"1.0\" encoding=\"utf-16\"?><FictionBook><description><title-info><coverpage><image href=\"#обложка\"/></coverpage></title-info></description><body><p>Текст 😀</p></body><binary id=\"b\">d29y\nbGQ=</binary><binary id=\"обложка\">aGVsbG8=</binary></FictionBook>";
        for bytes in [xml.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>(), xml.encode_utf16().flat_map(u16::to_be_bytes).collect()] {
            let book = read(&bytes).unwrap();
            assert_eq!(book.chapters[0].blocks[0].text, "Текст 😀");
            assert_eq!(book.cover.as_deref(), Some(b"hello".as_slice()));
            let (start, len) = split(&bytes).1["b"];
            assert_eq!(decode_base64(&bytes[start as usize..start as usize + len]).as_deref(), Some(b"world".as_slice()));
            // A file that was cut off in its cover, in the middle of a letter, still opens.
            assert_eq!(read(&bytes[..bytes.len() - 61]).unwrap().cover, None);
        }
    }

    #[test]
    fn an_empty_picture_does_not_hide_the_next_one() {
        let xml = BOOK.replace("<binary id", "<binary id=\"none\" content-type=\"image/jpeg\"/><binary id");
        assert_eq!(read(xml.as_bytes()).unwrap().cover.as_deref(), Some(b"hello".as_slice()));
    }

    #[test]
    fn stanzas_and_poems_stand_apart() {
        let looks = |section: &str| {
            let book = read(format!("<FictionBook><body><section>{section}</section></body></FictionBook>").as_bytes()).unwrap();
            book.chapters[0].blocks.iter().map(|b| (b.spaced, b.unindented)).collect::<Vec<_>>()
        };
        let long = "<p>Prose that is much longer than the lines of the poem in the middle of it.</p>";
        let poem = "<poem><stanza><v>One</v><v>Two</v></stanza><stanza><v>Three</v></stanza></poem>";
        assert_eq!(looks(&format!("{long}{poem}{long}{long}")), [(false, false), (true, true), (false, true), (true, true), (true, false), (false, false)]);
        assert_eq!(looks("<poem><stanza><v>One</v></stanza><stanza><v>Two</v></stanza></poem><p>End</p>"), [(true, true), (true, true), (true, false)]);
        assert_eq!(looks("<p>One</p><p>&#160;</p><p>Two</p><p>&#160;</p><p>Three</p>"), [(false, false); 3]);
    }

    #[test]
    fn the_title_of_a_poem_is_in_the_contents_only_if_it_names_the_section() {
        let titles = |body: &str| {
            let book = read(format!("<FictionBook><body>{body}</body></FictionBook>").as_bytes()).unwrap();
            book.headings().into_iter().map(|entry| entry.title).collect::<Vec<_>>()
        };
        let poem = |name: &str| format!("<poem><title><p>{name}</p><p>1785</p></title><stanza><title><p>I</p></title><v>Line</v></stanza></poem>");
        let (a, b) = (poem("A"), poem("B"));
        assert_eq!(titles(&format!("<section><title><p>One</p></title><p>Prose.</p>{a}<p>Prose.</p><section><title><p>Inner</p></title>{b}</section></section>")), ["One", "Inner"]);
        assert_eq!(titles(&format!("<section><title><p>One</p></title><epigraph>{a}</epigraph></section><section><p>Prose.</p>{b}</section>")), ["One"]);
        assert_eq!(titles(&format!("<section>{a}{b}</section>")), ["A 1785", "B 1785"]);
        assert_eq!(titles(&format!("<section><image href=\"#a\"/><epigraph><p>Said.</p></epigraph><empty-line/>{a}</section>")), ["A 1785"]);
        assert_eq!(titles(&format!("<section><title><p>One</p></title><section>{a}</section></section>")), ["One", "A 1785"]);
    }

    #[test]
    fn keeps_quoted_gt_in_titles_and_non_ascii_binary_ids_in_windows_1251() {
        let xml = "<?xml version=\"1.0\" encoding=\"windows-1251\"?><FictionBook xmlns:l=\"http://www.w3.org/1999/xlink\"><description><title-info><book-title>Т</book-title><coverpage><image l:href=\"#обложка.jpg\"/></coverpage></title-info></description><body><section><title attr=\"a>b\"><p>Глава</p></title><p>Текст</p></section></body><binary id=\"обложка.jpg\">aGVsbG8=</binary></FictionBook>";
        let (bytes, _, _) = encoding_rs::WINDOWS_1251.encode(xml);
        let book = read(&bytes).unwrap();
        assert_eq!(book.cover.as_deref(), Some(b"hello".as_slice()));
        assert_eq!(book.chapters[0].blocks[0].text, "Глава");
    }

    #[test]
    fn pictures_and_links_open_with_any_prefix() {
        for prefix in ["l", "xlink", "xl", "ns1", "XLINK"] {
            let xml = BOOK.replace("<p>Second part.</p>", "<p id=\"second\">Second <a l:href=\"#second\">part</a>.</p><image l:href=\"#cover.jpg\"/>").replace("l:href", &format!("{prefix}:href"));
            let book = read(xml.as_bytes()).unwrap();
            let blocks = &book.chapters[1].blocks;
            assert_eq!(book.cover.as_deref(), Some(b"hello".as_slice()), "{prefix}");
            assert_eq!((blocks[0].links[0].to, blocks[1].image.as_deref()), (Some((1, 0)), Some("#cover.jpg")), "{prefix}");
        }
    }

    #[test]
    fn the_first_picture_that_the_file_has_is_the_cover() {
        for pictures in ["<image l:href=\"#cover.jpg\"/><image l:href=\"#back\"/>", "<image l:href=\"#cover.jpg\"/><image l:href=\"#none\"/>", "<image/><image l:href=\"#none\"/><image l:href=\"#empty\"/><image l:href=\"#cover.jpg\"/>"] {
            let xml = BOOK.replace("<image l:href=\"#cover.jpg\"/>", pictures).replace("</FictionBook>", "<binary id=\"empty\"></binary><binary id=\"back\">d29ybGQ=</binary></FictionBook>");
            assert_eq!(read(xml.as_bytes()).unwrap().cover.as_deref(), Some(b"hello".as_slice()), "{pictures}");
        }
    }

    fn about(info: &str) -> Meta {
        read(format!("<FictionBook><description><title-info>{info}</title-info></description></FictionBook>").as_bytes()).unwrap().meta
    }

    #[test]
    fn a_nickname_stands_in_for_a_missing_name() {
        let ann = "<first-name>Ann</first-name><last-name>Lee</last-name>";
        let nick = "<nickname>Foo</nickname>";
        assert_eq!(about(&format!("<author>{nick}</author><author>{ann}</author>")).author, "Foo, Ann Lee");
        assert_eq!(about(&format!("<author>{ann}{nick}</author><author><first-name/><last-name></last-name></author>")).author, "Ann Lee");
        assert_eq!(about(&format!("<translator><first-name></first-name>{nick}</translator>")).translator, "Foo");
    }

    #[test]
    fn the_year_comes_from_the_text_of_a_date_or_else_from_its_value() {
        let year = |date: &str| about(date).published;
        assert_eq!(year("<date value=\"2006-04-14\">14 апреля 2006 г.</date>"), "2006");
        assert_eq!(year("<date value=\"2002-10-19\">19.10.02</date>"), "2002");
        assert_eq!(year("<date value=\"2002-10-19\"/>"), "2002");
        assert_eq!(year("<date value=\"2006-01-01\">1887</date>"), "1887");
        assert_eq!(year("<date>1958-1962</date>"), "1958");
        let quoted = "<annotation><poem><stanza><v>Line</v></stanza><date value=\"1820-01-01\">1820</date></poem></annotation>";
        assert_eq!((year(quoted), year(&format!("<date>1999</date>{quoted}"))), (String::new(), "1999".to_string()));
        assert_eq!(about(quoted).description, "Line 1820");
    }

    #[test]
    fn a_description_has_spaces_only_where_the_file_has_them() {
        let text = |annotation: &str| about(&format!("<annotation>{annotation}</annotation>")).description;
        assert_eq!(text("<p><strong>W</strong>hen (<emphasis>Nellie</emphasis>) sails up the <emphasis>Congo</emphasis>, <strong>by</strong> <emphasis>boat</emphasis>.</p>"), "When (Nellie) sails up the Congo, by boat.");
        assert_eq!(text("<p>One.</p><p>Two.</p><subtitle>Three</subtitle><poem><stanza><v>Four</v><v>Five</v></stanza><text-author>Six</text-author></poem>Seven<empty-line/>Eight"), "One. Two. Three Four Five Six Seven Eight");
    }

    fn texts(xml: &[u8]) -> Vec<String> {
        read(xml).unwrap().chapters.iter().map(|chapter| chapter.blocks.iter().map(|block| block.text.as_str()).collect::<Vec<_>>().join("/")).collect()
    }

    #[test]
    fn text_outside_the_sections_goes_with_the_next_one() {
        let body = "<title><p>Book</p></title><epigraph><p>Said once.</p></epigraph><section><p>One.</p></section> <p>Between.</p><section><p>Two.</p></section>";
        assert_eq!(texts(format!("<FictionBook><body>{body}\n</body></FictionBook>").as_bytes()), ["Book/Said once./One.", "Between./Two."]);
        assert_eq!(texts(format!("<FictionBook><body>{body}<p>After.</p></body></FictionBook>").as_bytes()), ["Book/Said once./One.", "Between./Two.", "After."]);
    }

    #[test]
    fn a_section_that_does_not_close_keeps_its_text() {
        let notes = "<body name=\"notes\"><section><p>A note.</p></section></body>";
        let open = "<FictionBook><body><section><p>One.</p></section><section><p>Two.</p><section><p>Three.</p></section><section><p>Four.</p></section>";
        assert_eq!(texts(format!("{open}</body>{notes}</FictionBook>").as_bytes()), ["One.", "Two./Three./Four."]);
        assert_eq!(texts(open.as_bytes()), ["One.", "Two./Three./Four."]);
        assert_eq!(texts(b"<FictionBook><body><section><section><p>One.</p></section><section><p>Two is c"), ["One./Two is c"]);
        assert_eq!(texts(b"<FictionBook><body><section><p>One.</p><p>Two.</p></sect"), ["One./Two."]);
    }

    #[test]
    fn the_pictures_are_not_text_in_a_file_with_an_open_body() {
        let xml = "\u{feff}<FictionBook><binary id=\"b\">d29ybGQ=</binary><body><section><p>One.</p><binary id=\"a\">aGVsbG8=</binary>";
        for bytes in [xml.as_bytes().to_vec(), xml.encode_utf16().flat_map(u16::to_le_bytes).collect()] {
            assert_eq!(texts(&bytes), ["One."]);
            let pictures = ["a", "b"].map(|id| picture(&bytes, &split(&bytes).1, id));
            assert_eq!(pictures, [Some(b"hello".to_vec()), Some(b"world".to_vec())]);
        }
    }

    #[test]
    fn the_contents_follow_the_sections() {
        let contents = |body: &str| {
            let book = read(format!("<FictionBook><body>{body}</body></FictionBook>").as_bytes()).unwrap();
            book.toc.into_iter().map(|entry| (entry.title, entry.chapter, entry.depth)).collect::<Vec<_>>()
        };
        let entries = |list: &[(&str, usize, usize)]| list.iter().map(|(title, chapter, depth)| (title.to_string(), *chapter, *depth)).collect::<Vec<_>>();
        let section = |title: &str, inner: &str| format!("<section><title><p>{title}</p></title>{inner}</section>");
        let text = "<p>Text.</p>";
        let part = section("Part One", &[section("Departure", &section("Night", text)), section("Arrival", text)].concat());
        assert_eq!(
            contents(&format!("<title><p>Book</p></title>{part}{}", section("Part Two", &section("Home", text)))),
            entries(&[("Book", 0, 0), ("Part One", 0, 0), ("Departure", 0, 1), ("Night", 0, 2), ("Arrival", 0, 1), ("Part Two", 1, 0), ("Home", 1, 1)])
        );
        // A section with no title does not make a level.
        let untitled = format!("<section>{}<section/>{}</section>", section("One", text), section("Two", text));
        assert_eq!(contents(&untitled), entries(&[("One", 0, 0), ("Two", 0, 0)]));
        assert_eq!(contents(&section("Part", &[section("Zero", text), untitled].concat())), entries(&[("Part", 0, 0), ("Zero", 0, 1), ("One", 0, 1), ("Two", 0, 1)]));
        assert_eq!(contents(&section("", &section("One", text))), entries(&[("One", 0, 0)]));
    }

    #[test]
    fn a_picture_opens_without_the_signs_at_the_end_of_its_base64() {
        for (letters, bytes) in [("aGVsbG8=", "hello"), ("aGVsbG8", "hello"), ("aGVs\nbA", "hell"), ("aGVsbG8h", "hello!")] {
            assert_eq!(decode_base64(letters.as_bytes()).as_deref(), Some(bytes.as_bytes()), "{letters}");
        }
    }
}
