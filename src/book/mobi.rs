//! Mobipocket and Kindle Format 8 (AZW3): a Palm database whose text records hold one long
//! run of HTML. The `mobi` crate reads the container and undoes the compression.

use super::html::{self, Token};
use super::{Book, Chapter, Meta, TocEntry};
use mobi::Mobi;
use mobi::headers::{Encryption, TextEncoding};

const EXTH_SUBJECT: u32 = 105;
const EXTH_COVER_OFFSET: u32 = 201;

pub fn read(bytes: Vec<u8>) -> Result<Book, String> {
    let file = Mobi::new(bytes).map_err(|e| format!("Not a Kindle or Mobipocket file: {e}"))?;
    if !matches!(file.encryption(), Encryption::No) {
        return Err("This book is locked with DRM, so Ribbon cannot open it.".into());
    }
    let mut text = file.content_as_string_lossy();
    // In a KF8 file the style sheets follow the text in the same stream.
    let flow = flow_end(&file).map(|end| floor_boundary(&text, end));
    let styles = html::Styles::parse(flow.map_or("", |end| &text[end..]));
    let kf8 = flow.inspect(|end| text.truncate(*end)).is_some();
    let exth = |position: u32| file.metadata.exth.get_record_position(position);
    let meta = Meta {
        title: file.title(),
        author: file.author().unwrap_or_default(),
        description: file.description().map(|d| html::squash(&html::blocks(&d).blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>().join(" "))).unwrap_or_default(),
        published: file.publish_date().map(|d| d.chars().take(4).collect()).unwrap_or_default(),
        tags: exth(EXTH_SUBJECT).into_iter().flatten().map(|s| String::from_utf8_lossy(s).into_owned()).collect(),
        ..Meta::default()
    };
    let images = file.image_records();
    let cover_at = exth(EXTH_COVER_OFFSET).and_then(|r| r.first()).and_then(|b| Some(u32::from_be_bytes(b.as_slice().try_into().ok()?) as usize));
    let cover = cover_at.and_then(|at| images.get(at)).or(images.first()).map(|r| r.content.to_vec());

    // Byte positions in the text only match the file's own when nothing was re-encoded.
    let exact = matches!(file.text_encoding(), TextEncoding::UTF8);
    let mut book = Book { meta, cover, ..Book::default() };
    let mut placed: Vec<(usize, usize)> = Vec::new();
    for (from, to) in parts(&text, kf8) {
        let mut parsed = html::blocks_with(&text[from..to], &styles, |name| name);
        if parsed.blocks.is_empty() {
            continue;
        }
        for block in &mut parsed.blocks {
            block.image = block.image.take().and_then(|src| record(&src));
        }
        placed.extend(parsed.starts.iter().map(|s| (from + s, book.chapters.len())));
        book.chapters.push(Chapter { title: String::new(), blocks: parsed.blocks });
    }
    if exact && !kf8 {
        // The chapter and block that hold a byte position of the text.
        let find = |filepos: usize| {
            let at = placed.partition_point(|(start, _)| *start <= filepos).checked_sub(1)?;
            let chapter = placed[at].1;
            Some((chapter, at - placed.partition_point(|(_, c)| *c < chapter)))
        };
        for link in book.chapters.iter_mut().flat_map(|c| &mut c.blocks).flat_map(|b| &mut b.links) {
            link.to = link.href.strip_prefix("filepos:").and_then(|at| at.parse().ok()).and_then(find);
        }
        for (title, filepos) in toc_links(&text) {
            if let Some((chapter, block)) = find(filepos) {
                book.toc.push(TocEntry { title, chapter, block, depth: 0 });
            }
        }
    }
    Ok(book)
}

/// The number of the picture record a source names, counted from 1: `recindex:00012` in an
/// old file, `kindle:embed:000C` (in base 32) in a KF8 one.
fn record(src: &str) -> Option<String> {
    let number = match src.strip_prefix("kindle:embed:") {
        Some(embed) => u32::from_str_radix(embed.split('?').next()?, 32).ok()?,
        None => src.strip_prefix("recindex:")?.parse().ok()?,
    };
    Some(format!("recindex:{number}"))
}

/// A picture by its record number in the file.
pub fn image(file: &std::path::Path, name: &str) -> Option<Vec<u8>> {
    let number: usize = name.strip_prefix("recindex:")?.parse().ok()?;
    let book = Mobi::from_path(file).ok()?;
    let first = book.metadata.mobi.first_image_index as usize;
    let records = book.raw_records();
    Some(records.records().get(first + number.checked_sub(1)?)?.content.to_vec())
}

/// Where the book's text ends in a KF8 file. Its style sheets follow in the same stream, and
/// the FDST record lists where each flow starts and stops.
fn flow_end(file: &Mobi) -> Option<usize> {
    let records = file.raw_records();
    let fdst = records.records().iter().find(|r| r.content.starts_with(b"FDST"))?.content;
    let word = |at: usize| Some(u32::from_be_bytes(fdst.get(at..at + 4)?.try_into().ok()?) as usize);
    let table = word(4)?;
    word(table + 4)
}

fn floor_boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// The byte ranges of the book's parts: a KF8 file strings whole XHTML documents together,
/// an older one marks page breaks.
fn parts(text: &str, kf8: bool) -> Vec<(usize, usize)> {
    let mut cuts = vec![0];
    for token in html::tokens(text) {
        let Token::Tag(tag) = token else { continue };
        let cut = if kf8 { tag.name == "html" && !tag.close } else { tag.name == "mbp:pagebreak" };
        if cut && tag.at > 0 {
            cuts.push(tag.at);
        }
    }
    cuts.push(text.len());
    cuts.windows(2).map(|w| (w[0], w[1])).collect()
}

/// A Mobipocket table of contents is a page of links, each to a byte position in the text.
/// The guide says where that page is.
fn toc_links(text: &str) -> Vec<(String, usize)> {
    let filepos = |tag: &html::Tag| tag.attr("filepos").and_then(|p| p.trim().parse::<usize>().ok());
    let toc_at = html::tokens(text).find_map(|t| match t {
        Token::Tag(tag) if tag.name == "reference" && tag.attr("type").as_deref() == Some("toc") => filepos(&tag),
        _ => None,
    });
    let Some(toc_at) = toc_at.filter(|at| text.is_char_boundary(*at)) else { return Vec::new() };
    let mut out = Vec::new();
    let mut link: Option<(usize, String)> = None;
    for token in html::tokens(&text[toc_at..]) {
        match token {
            Token::Tag(tag) if tag.name == "mbp:pagebreak" && !out.is_empty() => break,
            Token::Tag(tag) if tag.name == "a" && !tag.close => link = filepos(&tag).map(|at| (at, String::new())),
            Token::Tag(tag) if tag.name == "a" => {
                if let Some((at, title)) = link.take().filter(|(_, title)| !title.trim().is_empty()) {
                    out.push((html::squash(&title), at));
                }
            }
            Token::Text(raw) => {
                if let Some((_, title)) = &mut link {
                    title.push_str(&html_escape::decode_html_entities(raw));
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_old_files_at_page_breaks_and_kf8_at_documents() {
        let old = "<html><body><p>one</p><mbp:pagebreak/><p>two</p></body></html>";
        assert_eq!(parts(old, false).len(), 2);
        let kf8 = "<?xml?><html><body></body></html><p>one</p><html><body></body></html><p>two</p>";
        let cut: Vec<_> = parts(kf8, true).into_iter().map(|(a, b)| &kf8[a..b]).collect();
        assert_eq!(cut, ["<?xml?>", "<html><body></body></html><p>one</p>", "<html><body></body></html><p>two</p>"]);
    }

    #[test]
    fn picture_sources_name_a_record() {
        assert_eq!(record("recindex:00012").as_deref(), Some("recindex:12"));
        assert_eq!(record("kindle:embed:000C?mime=image/jpg").as_deref(), Some("recindex:12"));
        assert_eq!(record("images/cover.jpg"), None);
    }

    #[test]
    fn reads_the_contents_page_the_guide_points_to() {
        let body = "<p>one</p><mbp:pagebreak/><p><a filepos=0000000009>Chapter <i>One</i></a></p><p><a filepos=15>Two</a></p><mbp:pagebreak/>";
        let at = 80 + body.find("<p><a").unwrap();
        let guide = format!("{:<80}", format!("<guide><reference type=\"toc\" filepos={at:010} /></guide>"));
        assert_eq!(guide.len(), 80);
        let text = format!("{guide}{body}<p>after</p>");
        assert_eq!(toc_links(&text), [("Chapter One".to_string(), 9), ("Two".to_string(), 15)]);
    }
}
