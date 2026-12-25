use super::html::{self, Token};
use super::{Book, Chapter, ImageStore, Meta, place_of};
use crate::hash::FastMap;
use base64::Engine;
use std::borrow::Cow;

pub fn read(bytes: &[u8]) -> Result<Book, String> {
    let encoding = encoding_of(bytes);
    let binaries_at = if encoding.is_ascii_compatible() { html::find_ascii_ci(bytes, b"<binary").unwrap_or(bytes.len()) } else { bytes.len() };
    let source = decode_with(encoding, &bytes[..binaries_at]);
    if !source.contains("<FictionBook") {
        return Err("Not a FictionBook file.".into());
    }
    let (meta, cover_id) = metadata(&source);
    let binaries = binary_offsets_from(bytes, encoding, if encoding.is_ascii_compatible() { binaries_at } else { 0 });
    let secs = sections(&source);
    let parse_section = |section: &&str| {
        html::fb2_blocks(section, |name| match name {
            "title" => "hgroup",
            "emphasis" => "i",
            "strong" => "b",
            "strikethrough" => "s",
            "subtitle" => "h3",
            "v" | "text-author" | "stanza" | "poem" | "annotation" => "p",
            "epigraph" | "cite" => "blockquote",
            "empty-line" => "hr",
            name => name,
        })
    };
    let parsed_sections: Vec<html::Parsed> = if secs.len() >= 4 {
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).min(secs.len()).min(8);
        let chunk = secs.len().div_ceil(threads);
        std::thread::scope(|scope| {
            let handles: Vec<_> = secs.chunks(chunk).map(|part| scope.spawn(|| part.iter().map(parse_section).collect::<Vec<_>>())).collect();
            handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
        })
    } else {
        secs.iter().map(parse_section).collect()
    };
    let cover = cover_id.and_then(|id| binaries.get(&id).and_then(|&(start, len)| decode_base64(&bytes[start as usize..start as usize + len])));
    let mut book = Book { meta, cover, images: ImageStore::fb2(binaries), indented: true, ..Book::default() };
    let mut ids = FastMap::default();
    for parsed in parsed_sections {
        ids.extend(parsed.anchors.into_iter().map(|(id, block)| (id, (book.chapters.len(), block))));
        if parsed.blocks.is_empty() {
            continue;
        }
        book.chapters.push(Chapter { title: String::new(), blocks: parsed.blocks });
    }
    let lengths: Vec<usize> = book.chapters.iter().map(|chapter| chapter.blocks.len()).collect();
    for link in book.chapters.iter_mut().flat_map(|c| &mut c.blocks).flat_map(|b| &mut b.links) {
        link.to = link.href.strip_prefix('#').and_then(|id| ids.get(id)).and_then(|&(chapter, block)| place_of(&lengths, chapter, block));
    }
    Ok(book)
}

pub fn image(file: &std::path::Path, name: &str) -> Option<Vec<u8>> {
    let id = name.strip_prefix('#')?;
    let bytes = std::fs::read(file).ok()?;
    let &(start, len) = binary_offsets(&bytes).get(id)?;
    decode_base64(&bytes[start as usize..start as usize + len])
}

fn decode_base64(raw: &[u8]) -> Option<Vec<u8>> {
    let mut packed = Vec::with_capacity(raw.len());
    packed.extend(raw.iter().copied().filter(|b| !b.is_ascii_whitespace()));
    base64::engine::general_purpose::STANDARD.decode(&packed).ok()
}

fn binary_offsets(bytes: &[u8]) -> FastMap<String, (u64, usize)> {
    binary_offsets_from(bytes, encoding_of(bytes), 0)
}

fn binary_offsets_from(bytes: &[u8], encoding: &'static encoding_rs::Encoding, mut pos: usize) -> FastMap<String, (u64, usize)> {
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
        let id = html::tokens(&header).next().and_then(|t| match t {
            Token::Tag(tag) => tag.attr("id"),
            _ => None,
        });
        let body_len = html::find_ascii_ci(&bytes[header_end..], close).unwrap_or(bytes.len() - header_end);
        if let Some(id) = id {
            out.insert(id, (header_end as u64, body_len));
        }
        pos = header_end + body_len;
    }
    out
}

fn encoding_of(bytes: &[u8]) -> &'static encoding_rs::Encoding {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(200)]).to_ascii_lowercase();
    let label = head.split_once("encoding=").and_then(|(_, rest)| rest.trim_start_matches(['"', '\'']).split(['"', '\'']).next().map(str::to_string));
    label.and_then(|l| encoding_rs::Encoding::for_label(l.as_bytes())).unwrap_or(encoding_rs::UTF_8)
}

fn decode_with<'a>(encoding: &'static encoding_rs::Encoding, bytes: &'a [u8]) -> Cow<'a, str> {
    if encoding == encoding_rs::UTF_8 {
        let slice = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        if let Ok(s) = std::str::from_utf8(slice) {
            return Cow::Borrowed(s);
        }
    }
    encoding.decode(bytes).0
}

fn metadata(source: &str) -> (Meta, Option<String>) {
    let mut meta = Meta::default();
    let mut cover = None;
    let mut path: Vec<String> = Vec::new();
    let mut person = [String::new(), String::new(), String::new()];
    for token in html::fb2_tokens(source) {
        match token {
            Token::Tag(tag) if tag.close => {
                if matches!(tag.name.as_ref(), "author" | "translator") && path.iter().any(|p| p == "title-info") {
                    let name = person.iter().filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join(" ");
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
                if inside && tag.name == "image" && path.iter().any(|p| p == "coverpage") {
                    cover = tag.attr("l:href").or_else(|| tag.attr("xlink:href")).or_else(|| tag.attr("href")).map(|h| h.trim_start_matches('#').to_string());
                }
                if !tag.empty {
                    path.push(tag.name.into_owned());
                }
            }
            Token::Text(raw) | Token::Literal(raw) => {
                let value = html::squash(&html_escape::decode_html_entities(raw));
                if value.is_empty() || !path.iter().any(|p| p == "title-info") {
                    continue;
                }
                let parent = path.iter().rev().nth(1).map(String::as_str);
                match (path.last().map(String::as_str), parent) {
                    (Some("book-title"), _) => meta.title = value,
                    (Some("first-name"), Some("author" | "translator")) => person[0] = value,
                    (Some("middle-name"), Some("author" | "translator")) => person[1] = value,
                    (Some("last-name"), Some("author" | "translator")) => person[2] = value,
                    (Some("genre"), _) => meta.tags.push(value.replace('_', " ")),
                    (Some("lang"), _) => meta.language = value,
                    (Some("date"), _) => meta.published = value.chars().filter(char::is_ascii_digit).take(4).collect(),
                    _ if path.iter().any(|p| p == "annotation") => {
                        if !meta.description.is_empty() {
                            meta.description.push(' ');
                        }
                        meta.description.push_str(&value);
                    }
                    _ => {}
                }
            }
        }
    }
    (meta, cover)
}

fn sections(source: &str) -> Vec<&str> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let (mut body, mut depth, mut start, mut pos) = (None, 0usize, 0usize, 0usize);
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
            if !close && body.is_none() {
                body = Some(tag_at);
            } else if close {
                if out.is_empty() {
                    out.extend(body.map(|from| &source[from..tag_at]));
                }
                break;
            }
            pos = tag_at + html::tag_end(rest);
        } else if matches!(first, b's' | b'S')
            && rest.len() >= name_off + 7
            && rest[name_off..name_off + 7].eq_ignore_ascii_case(b"section")
            && is_tag_delim(rest.get(name_off + 7).copied())
        {
            let end = html::tag_end(rest);
            if !close && body.is_some() {
                let inner = &source[tag_at + 1..tag_at + end].trim_end_matches('>');
                if !inner.trim_end().ends_with('/') {
                    if depth == 0 {
                        start = tag_at;
                    }
                    depth += 1;
                }
            } else if close && depth > 0 {
                depth -= 1;
                if depth == 0 {
                    out.push(&source[start..tag_at]);
                }
            }
            pos = tag_at + end;
        } else {
            pos = tag_at + 1;
        }
    }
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
        let (bytes, _, _) = encoding_rs::WINDOWS_1251.encode("<?xml version=\"1.0\" encoding=\"windows-1251\"?><FictionBook><description><title-info><book-title>Анна Каренина</book-title></title-info></description><body><section><p>Все счастливые семьи</p></section></body></FictionBook>");
        let book = read(&bytes).unwrap();
        assert_eq!(book.meta.title, "Анна Каренина");
        assert_eq!(book.chapters[0].blocks[0].text, "Все счастливые семьи");
    }

    #[test]
    fn keeps_quoted_gt_in_titles_and_non_ascii_binary_ids_in_windows_1251() {
        let xml = "<?xml version=\"1.0\" encoding=\"windows-1251\"?><FictionBook xmlns:l=\"http://www.w3.org/1999/xlink\"><description><title-info><book-title>Т</book-title><coverpage><image l:href=\"#обложка.jpg\"/></coverpage></title-info></description><body><section><title attr=\"a>b\"><p>Глава</p></title><p>Текст</p></section></body><binary id=\"обложка.jpg\">aGVsbG8=</binary></FictionBook>";
        let (bytes, _, _) = encoding_rs::WINDOWS_1251.encode(xml);
        let book = read(&bytes).unwrap();
        assert_eq!(book.cover.as_deref(), Some(b"hello".as_slice()));
        assert_eq!(book.chapters[0].blocks[0].text, "Глава");
    }
}
