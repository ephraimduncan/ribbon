use super::html::{self, Token};
use super::{Block, Book, Chapter, Kind, Meta, TocEntry, UNREAD, inline_picture, place_of, read_parts, sheets, unread, year};
use crate::hash::FastMap;
use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::{Cursor, Read};

type Zip<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;

pub fn read(bytes: &[u8]) -> Result<Book, String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("Not an EPUB file: {e}"))?;
    let container = text(&mut zip, "META-INF/container.xml").ok_or("The EPUB has no container file.")?;
    let opf_path = html::tokens(&container)
        .find_map(|t| match t {
            Token::Tag(tag) if local(&tag.name) == "rootfile" => tag.attr("full-path"),
            _ => None,
        })
        .ok_or("The EPUB names no package file.")?;
    let opf = text(&mut zip, &opf_path).ok_or("The EPUB's package file is missing.")?;
    let package = Package::parse(&opf, &opf_path);
    // The list of encrypted files can also hold fonts, or stay behind in a book that is no longer locked.
    let encrypted = text(&mut zip, "META-INF/encryption.xml").map(|list| encrypted_files(&list)).unwrap_or_default();
    if package.spine.iter().any(|path| encrypted.contains(path) && bytes_of(&mut zip, path).is_some_and(|page| std::str::from_utf8(&page).is_err())) {
        return Err("This book is locked with DRM, so Ribbon cannot open it.".into());
    }

    let mut book = Book { meta: package.meta.clone(), ..Book::default() };
    let mut placed: FastMap<String, (usize, HashMap<String, usize>)> = FastMap::default();
    let mut files = Vec::new();
    let paths: Vec<&String> = package.spine.iter().filter(|path| zip.index_for_name(path).is_some()).collect();
    let base = html::Styles::default();
    let pages = read_parts(&paths, |path| {
        let source = text(&mut zip.clone(), path)?;
        let linked = sheets::linked(&source, path, join, &base);
        Some((source, linked))
    });
    let pages: Vec<(String, Vec<String>)> = pages.into_iter().map(|page| page.flatten().unwrap_or_else(|| (UNREAD.into(), Vec::new()))).collect();
    let styles = sheets::styles(pages.iter().map(|(_, linked)| linked.as_slice()), join, &base, |path| text(&mut zip, path));
    let parsed = read_parts(&pages, |(source, linked)| html::read_with_embedded(source, &styles[linked.as_slice()]));
    let read: Vec<(&String, html::Parsed)> = paths.into_iter().zip(parsed.into_iter().map(|page| page.unwrap_or_else(unread))).collect();
    let usual = html::usual(read.iter().map(|(_, parsed)| parsed));
    book.indented = usual.indented;
    let mut notes = false;
    for (path, mut parsed) in read {
        parsed.settle(&usual);
        let empty = parsed.blocks.is_empty();
        let note = is_note(&parsed.blocks);
        let (chapter, first) = match book.chapters.last() {
            Some(last) if empty || (note && notes) => (book.chapters.len() - 1, last.blocks.len()),
            _ => (book.chapters.len(), 0),
        };
        parsed.anchors.values_mut().for_each(|block| *block += first);
        // The empty id stands for the file itself.
        if !empty {
            parsed.anchors.insert(String::new(), first);
        }
        placed.insert(path.clone(), (chapter, parsed.anchors));
        if empty {
            continue;
        }
        notes = note;
        files.push((path, chapter, first..first + parsed.blocks.len()));
        if first == 0 {
            book.chapters.push(Chapter { title: String::new(), blocks: parsed.blocks });
        } else {
            parsed.blocks[0].spaced = true;
            book.chapters[chapter].blocks.append(&mut parsed.blocks);
        }
    }
    let lengths: Vec<usize> = book.chapters.iter().map(|chapter| chapter.blocks.len()).collect();
    let find = |from: &str, href: &str| {
        let (path, id) = href.split_once('#').unwrap_or((href, ""));
        let path = if path.is_empty() { from.to_string() } else { join(from, path) };
        let (chapter, anchors) = placed.get(&path)?;
        let block = anchors.get(id).or_else(|| anchors.get(percent_decode(id).as_ref())).or_else(|| anchors.get(""))?;
        place_of(&lengths, *chapter, *block)
    };
    for (file, chapter, blocks) in files {
        for block in &mut book.chapters[chapter].blocks[blocks] {
            for link in block.links.iter_mut().filter(|l| !l.href.split('#').next().unwrap_or_default().contains(':')) {
                link.to = find(file, &link.href);
            }
            block.image = block.image.take().map(|src| if src.starts_with("data:") { src } else { join(file, &src) });
        }
    }
    let mut titles = Vec::new();
    if let Some((path, source)) = package.toc_path.as_ref().and_then(|path| Some((path, text(&mut zip, path)?))) {
        // A name that leads nowhere takes the place of the first entry below it.
        let mut parts: Vec<(String, usize)> = Vec::new();
        for (title, href, depth) in toc_links(&source, path) {
            parts.retain(|(_, part)| *part < depth);
            let place = href.as_deref().and_then(|href| find(path, href));
            let Some((chapter, block)) = place else {
                parts.push((title, depth));
                continue;
            };
            // An id at the end of the file before names the chapter only if no entry leads to its own file.
            let own = href.as_deref().and_then(|href| find(path, href.split('#').next()?)) == place;
            if block == 0 {
                titles.push((!own, chapter, title.clone()));
            }
            parts.push((title, depth));
            book.toc.extend(parts.drain(..).map(|(title, depth)| TocEntry { title, chapter, block, depth }));
        }
    }
    titles.sort_by_key(|(late, ..)| *late);
    for (_, chapter, title) in titles {
        if let Some(chapter) = book.chapters.get_mut(chapter).filter(|c| c.title.is_empty()) {
            chapter.title = title;
        }
    }
    let opening = book.chapters.iter().take(3).find_map(|c| match c.blocks.as_slice() {
        [only] => only.image.clone(),
        _ => None,
    });
    let covers = [package.cover.clone(), opening, package.cover_guess.clone()];
    book.cover = covers.into_iter().flatten().find_map(|path| inline_picture(&path).or_else(|| bytes_of(&mut zip, &path)));
    book.fonts = package.fonts.iter().filter_map(|path| bytes_of(&mut zip, path)).map(|font| unscramble(font, &package.ids)).collect();
    Ok(book)
}

fn encrypted_files(list: &str) -> Vec<String> {
    html::tokens(list)
        .filter_map(|token| match token {
            Token::Tag(tag) if local(&tag.name) == "cipherreference" => tag.attr("uri").map(|uri| join("", &uri)),
            _ => None,
        })
        .collect()
}

/// Clears the start of a font that the book scrambles with a key from its identifier. The IDPF key is the SHA-1 of the
/// identifier, the Adobe key its UUID. The key that gives the first bytes of a font is the right one.
fn unscramble(mut font: Vec<u8>, ids: &[String]) -> Vec<u8> {
    let opens = |key: &[u8]| {
        let start: Vec<u8> = font.iter().zip(key).take(4).map(|(byte, key)| byte ^ key).collect();
        matches!(start.as_slice(), b"\0\x01\0\0" | b"OTTO" | b"true" | b"ttcf")
    };
    if opens(&[0; 4]) {
        return font;
    }
    let keys = ids.iter().flat_map(|id| {
        let hash = digest(&SHA1_FOR_LEGACY_USE_ONLY, id.as_bytes()).as_ref().to_vec();
        let hex = id.rsplit(':').next().unwrap_or_default().replace('-', "");
        let uuid = u128::from_str_radix(&hex, 16).ok().filter(|_| hex.len() == 32).map(|uuid| uuid.to_be_bytes().to_vec());
        [Some((hash, 1040)), uuid.map(|uuid| (uuid, 1024))]
    });
    if let Some((key, length)) = keys.flatten().find(|(key, _)| opens(key)) {
        font.iter_mut().take(length).zip(key.iter().cycle()).for_each(|(byte, key)| *byte ^= key);
    }
    font
}

/// The name of a tag without its namespace prefix. A `dc:` name keeps it, apart from the package's own tags.
fn local(name: &str) -> &str {
    match name.split_once(':') {
        Some((prefix, rest)) if prefix != "dc" => rest,
        _ => name,
    }
}

fn is_note(blocks: &[Block]) -> bool {
    let marked = |block: &Block| {
        block.links.first().filter(|link| link.range.start == 0).is_some_and(|link| {
            let mark = &block.text[link.range.clone()];
            let number = mark.trim_matches(['[', ']', '(', ')']);
            mark.len() <= 4 || (number.chars().count() <= 4 && !number.contains(char::is_alphabetic))
        })
    };
    blocks.len() <= 4 && blocks.first().is_some_and(marked) && blocks.iter().all(|block| matches!(block.kind, Kind::Para | Kind::Quote))
}

#[derive(Default)]
struct Package {
    meta: Meta,
    ids: Vec<String>,
    spine: Vec<String>,
    toc_path: Option<String>,
    cover: Option<String>,
    /// A picture with "cover" somewhere in its name. The picture on the first page is a better choice.
    cover_guess: Option<String>,
    fonts: Vec<String>,
}

struct Item {
    id: String,
    path: String,
    kind: String,
    properties: String,
}

impl Item {
    fn is(&self, property: &str) -> bool {
        self.properties.split_whitespace().any(|known| known == property)
    }
}

struct Creator {
    id: String,
    roles: String,
    name: String,
    /// The book names it as a creator and not as a contributor.
    main: bool,
}

impl Creator {
    fn has(&self, role: &str) -> bool {
        self.roles.split_whitespace().any(|known| known.eq_ignore_ascii_case(role))
    }
}

impl Package {
    fn parse(opf: &str, opf_path: &str) -> Package {
        let mut p = Package::default();
        let mut manifest: Vec<Item> = Vec::new();
        let mut spine_ids = Vec::new();
        let mut ncx_id = None;
        let mut cover_id = None;
        let mut field: Option<(String, Option<String>, String)> = None;
        let mut creators: Vec<Creator> = Vec::new();
        let mut collections: Vec<(String, String)> = Vec::new();
        let mut refined: Vec<(String, String, String)> = Vec::new();
        let mut dates: Vec<(String, String)> = Vec::new();
        let mut prefix = String::from("opf");
        let target = |tag: &html::Tag| tag.attr("refines").and_then(|target| target.rsplit('#').next().map(String::from));
        let number = |text: &str| text.parse::<f64>().ok().filter(|n| n.is_finite()).unwrap_or(0.0);
        for token in html::tokens(opf) {
            let tag = match token {
                Token::Tag(tag) => tag,
                Token::Text(raw) | Token::Literal(raw) => {
                    if let Some((_, _, text)) = &mut field {
                        text.push_str(&html::decoded(raw));
                    }
                    continue;
                }
            };
            let name = local(&tag.name);
            let inner = !name.starts_with("dc:") && !matches!(name, "meta" | "metadata" | "manifest");
            if inner && let Some((field, _, text)) = &mut field {
                // Only a description keeps the tags inside it: they part its paragraphs.
                if field == "dc:description" {
                    text.push_str(&format!("<{}{name}>", if tag.close { "/" } else { "" }));
                } else if name == "br" {
                    text.push(' ');
                }
                continue;
            }
            if let Some((field, about, text)) = field.take() {
                let value = html::squash(&text);
                match field.as_str() {
                    _ if value.is_empty() => {}
                    "dc:identifier" => p.ids.push(value.split_whitespace().collect()),
                    "dc:title" if p.meta.title.is_empty() => p.meta.title = value,
                    "dc:creator" | "dc:contributor" => {
                        if let Some(last) = creators.last_mut() {
                            last.name = value;
                        }
                    }
                    "dc:description" => p.meta.description = html::squash(&html::blocks(&value).blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>().join(" ")),
                    "dc:date" => dates.push((about.unwrap_or_default().to_lowercase(), year(&value))),
                    "dc:language" if p.meta.language.is_empty() => p.meta.language = value,
                    "dc:subject" => p.meta.tags.push(value),
                    "belongs-to-collection" => collections.push((about.unwrap_or_default(), value)),
                    "role" | "collection-type" | "group-position" => refined.push((about.unwrap_or_default(), field, value)),
                    _ => {}
                }
            }
            if tag.close {
                continue;
            }
            // The package's own attributes on a `dc:` element have the prefix of its tags.
            let own = |attr: &str| tag.attr(&format!("{prefix}:{attr}")).or_else(|| tag.attr(attr));
            match name {
                "package" => prefix = tag.name.split_once(':').map_or(prefix, |(prefix, _)| prefix.to_string()),
                "item" => manifest.push(Item {
                    id: tag.attr("id").unwrap_or_default(),
                    path: join(opf_path, &tag.attr("href").unwrap_or_default()),
                    kind: tag.attr("media-type").unwrap_or_default().to_ascii_lowercase(),
                    properties: tag.attr("properties").unwrap_or_default(),
                }),
                "itemref" => spine_ids.extend(tag.attr("idref")),
                "spine" => ncx_id = tag.attr("toc"),
                "meta" => {
                    let content = tag.attr("content").unwrap_or_default();
                    match tag.attr("name").as_deref() {
                        Some("cover") => cover_id = Some(content),
                        Some("calibre:series") => p.meta.series = content,
                        Some("calibre:series_index") => p.meta.series_index = number(&content),
                        _ => {}
                    }
                    if let Some(property) = tag.attr("property").filter(|_| !tag.empty) {
                        let about = if property == "belongs-to-collection" { tag.attr("id") } else { target(&tag) };
                        field = Some((property, about, String::new()));
                    }
                }
                name if name.starts_with("dc:") => {
                    if matches!(name, "dc:creator" | "dc:contributor") {
                        let main = name == "dc:creator";
                        let roles = own("role").filter(|role| !role.is_empty()).unwrap_or_else(|| if main { "aut".into() } else { String::new() });
                        creators.push(Creator { id: tag.attr("id").unwrap_or_default(), roles, name: String::new(), main });
                    }
                    if !tag.empty {
                        field = Some((name.to_string(), own("event"), String::new()));
                    }
                }
                _ => {}
            }
        }
        dates.retain(|(_, year)| !year.is_empty());
        let published = dates.iter().find(|(event, _)| event.contains("publication")).or_else(|| dates.iter().find(|(event, _)| !matches!(event.as_str(), "modification" | "conversion")));
        p.meta.published = published.map(|(_, year)| year.clone()).unwrap_or_default();
        for creator in creators.iter_mut().filter(|creator| !creator.id.is_empty()) {
            let roles: Vec<&str> = refined.iter().filter(|(target, name, _)| *target == creator.id && name == "role").map(|(_, _, role)| role.as_str()).collect();
            if !roles.is_empty() {
                creator.roles = roles.join(" ");
            }
        }
        let refined = |id: &str, property: &str| refined.iter().find(|(target, name, _)| target == id && name == property).map(|(_, _, value)| value);
        let series = collections.iter().find(|(id, _)| refined(id, "collection-type").is_some_and(|kind| kind.eq_ignore_ascii_case("series")));
        if let Some((id, name)) = series.or_else(|| collections.first().filter(|_| p.meta.series.is_empty())) {
            p.meta.series = name.clone();
            p.meta.series_index = refined(id, "group-position").or_else(|| refined("", "group-position")).map_or(0.0, |position| number(position));
        }
        let names = |wanted: fn(&Creator) -> bool| creators.iter().filter(|c| !c.name.is_empty() && wanted(c)).map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ");
        p.meta.author = names(|c| c.has("aut"));
        p.meta.translator = names(|c| c.has("trl"));
        if p.meta.author.is_empty() {
            p.meta.author = names(|c| c.main && !c.has("trl"));
        }
        let by_id: FastMap<&str, &Item> = manifest.iter().map(|item| (item.id.as_str(), item)).collect();
        p.spine = spine_ids.iter().filter_map(|id| by_id.get(id.as_str())).filter(|item| is_page(&item.kind)).map(|item| item.path.clone()).collect();
        let nav = manifest.iter().find(|item| item.is("nav"));
        let ncx = ncx_id.and_then(|id| by_id.get(id.as_str()).copied()).or_else(|| manifest.iter().find(|item| item.kind == "application/x-dtbncx+xml"));
        p.toc_path = nav.or(ncx).map(|item| item.path.clone());
        let pictures = || manifest.iter().filter(|item| item.kind.starts_with("image/"));
        let by_property = pictures().find(|item| item.is("cover-image"));
        let by_meta = cover_id.and_then(|id| pictures().find(|item| item.id == id));
        let by_name = |fits: fn(&str) -> bool| pictures().filter(|item| fits(&format!("{} {}", item.id, item.path.rsplit('/').next().unwrap_or_default()).to_lowercase())).min_by_key(|item| (item.path.len(), &item.path));
        p.fonts = manifest
            .iter()
            .map(|item| &item.path)
            .filter(|path| {
                let b = path.as_bytes();
                b.len() >= 4 && (b[b.len() - 4..].eq_ignore_ascii_case(b".ttf") || b[b.len() - 4..].eq_ignore_ascii_case(b".otf"))
            })
            .cloned()
            .collect();
        p.cover = by_property.or(by_meta).or_else(|| by_name(names_a_cover)).map(|item| item.path.clone());
        p.cover_guess = by_name(|name| name.contains("cover")).map(|item| item.path.clone());
        p
    }
}

fn names_a_cover(name: &str) -> bool {
    let words = || name.split(|c: char| !c.is_alphabetic());
    words().any(|word| matches!(word, "cover" | "coverimage" | "coverimg" | "coverpage" | "coverart" | "frontcover" | "bookcover")) && !words().any(|word| matches!(word, "back" | "rear" | "inside" | "inner"))
}

fn is_page(kind: &str) -> bool {
    kind.contains("html") || matches!(kind, "" | "text/x-oeb1-document" | "application/x-dtbook+xml" | "application/xml" | "text/xml")
}

/// The title, the address and the depth of each entry. The name of a part can have no address.
fn toc_links(source: &str, path: &str) -> Vec<(String, Option<String>, usize)> {
    let mut out: Vec<(String, Option<String>, usize)> = Vec::new();
    let ncx = path.ends_with(".ncx") || source.contains("<navMap") || source.contains(":navMap");
    let (mut depth, mut in_toc, mut label, mut href) = (0usize, ncx, None::<String>, None::<String>);
    let mut reading = false;
    // A name that is still open when a list starts below it has no link of its own.
    let part = |label: Option<String>, depth: usize| {
        let title = html::squash(&label?);
        (depth > 0 && !title.is_empty()).then(|| (title, None, depth - 1))
    };
    for token in html::tokens(source) {
        match token {
            Token::Tag(tag) => match (local(&tag.name), tag.close) {
                ("navpoint" | "ol", false) => {
                    out.extend(part(label.take(), depth));
                    depth += 1;
                }
                ("navpoint" | "ol", true) => (depth, label) = (depth.saturating_sub(1), None),
                ("navlabel", false) | ("text", false) if ncx => label = Some(label.take().unwrap_or_default()),
                // The lists of pages and figures have no navPoint around their entries.
                ("content", false) if ncx && depth > 0 => {
                    if let (Some(title), Some(src)) = (label.take(), tag.attr("src")) {
                        out.push((html::squash(&title), Some(src), depth - 1));
                    }
                }
                ("nav", false) => in_toc = tag.attr("epub:type").is_none_or(|t| t.contains("toc")),
                ("nav", true) => in_toc = ncx,
                ("li", _) if !ncx => {
                    reading = false;
                    label = (in_toc && !tag.close).then(String::new);
                }
                ("rt" | "rp" | "rtc", close) => reading = !close && !tag.empty,
                ("a", false) if !ncx && in_toc => {
                    reading = false;
                    href = tag.attr("href").filter(|href| !matches!(href.as_str(), "" | "#"));
                    if href.is_some() {
                        label = Some(String::new());
                    }
                }
                ("a", true) if !ncx && href.is_some() => {
                    if let Some(title) = label.take() {
                        out.push((html::squash(&title), href.take(), depth.saturating_sub(1)));
                    }
                }
                (name, _) if name == "br" || html::is_block(name) => {
                    if let Some(label) = &mut label {
                        label.push(' ');
                    }
                }
                _ => {}
            },
            Token::Text(_) | Token::Literal(_) if reading => {}
            Token::Text(raw) => {
                if let Some(label) = &mut label {
                    label.push_str(&html::decoded(raw));
                }
            }
            Token::Literal(text) => {
                if let Some(label) = &mut label {
                    label.push_str(text);
                }
            }
        }
    }
    out
}

fn join(from: &str, href: &str) -> String {
    let href = percent_decode(href);
    if !href.contains('/') && href != "." && href != ".." {
        match from.rsplit_once('/') {
            Some((dir, _)) => format!("{dir}/{href}"),
            None => href.into_owned(),
        }
    } else {
        let mut parts: Vec<&str> = from.split('/').collect();
        parts.pop();
        for part in href.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                part => parts.push(part),
            }
        }
        parts.join("/")
    }
}

pub(super) fn percent_decode(s: &str) -> Cow<'_, str> {
    if !s.as_bytes().contains(&b'%') {
        return Cow::Borrowed(s);
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%').then(|| s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        out.push(hex.unwrap_or(bytes[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    Cow::Owned(String::from_utf8_lossy(&out).into_owned())
}

pub(crate) const MAX_PREALLOC: usize = 16 * 1024 * 1024;

pub fn image(file: &std::path::Path, path: &str) -> Option<Vec<u8>> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(file).ok()?).ok()?;
    let mut entry = zip.by_name(path).ok()?;
    let mut out = Vec::with_capacity(entry.size().min(MAX_PREALLOC as u64) as usize);
    entry.read_to_end(&mut out).ok()?;
    Some(out)
}

fn bytes_of(zip: &mut Zip, path: &str) -> Option<Vec<u8>> {
    let mut file = zip.by_name(path).ok()?;
    let mut out = Vec::with_capacity(file.size().min(MAX_PREALLOC as u64) as usize);
    file.read_to_end(&mut out).ok()?;
    Some(out)
}

fn text(zip: &mut Zip, path: &str) -> Option<String> {
    let bytes = bytes_of(zip, path)?;
    if !bytes.starts_with(b"\xEF\xBB\xBF") {
        match String::from_utf8(bytes) {
            Ok(s) => return Some(s),
            Err(err) => {
                let raw = err.into_bytes();
                return Some(super::fb2::decode(&raw).0.into_owned());
            }
        }
    }
    Some(encoding_rs::UTF_8.decode(&bytes).0.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn epub(files: &[(&str, &str)]) -> Vec<u8> {
        zipped(&files.iter().map(|(name, body)| (*name, body.as_bytes())).collect::<Vec<_>>())
    }

    fn zipped(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(&mut out);
        for (name, body) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(body).unwrap();
        }
        zip.finish().unwrap();
        out.into_inner()
    }

    const CONTAINER: &str = r#"<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#;

    #[test]
    fn reads_metadata_spine_and_ncx() {
        let opf = r#"<package><metadata>
            <dc:title>Moby-Dick</dc:title><dc:creator opf:role="aut">Herman Melville</dc:creator>
            <dc:contributor opf:role="trl">A. Translator</dc:contributor>
            <dc:subject>sea</dc:subject><dc:subject>classics</dc:subject><dc:date>1851-10-18</dc:date>
            <meta name="calibre:series" content="Whales"/><meta name="calibre:series_index" content="2"/>
            </metadata><manifest>
            <item id="c1" href="text/ch1.xhtml" media-type="application/xhtml+xml"/>
            <item id="c2" href="text/ch%202.xhtml" media-type="application/xhtml+xml"/>
            <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
            </manifest><spine toc="ncx"><itemref idref="c1"/><itemref idref="c2"/></spine></package>"#;
        let ncx = r#"<ncx><docTitle><text>Moby-Dick</text></docTitle><navMap><navPoint><navLabel><text>Loomings</text></navLabel><content src="text/ch1.xhtml"/></navPoint>
            <navPoint><navLabel><text>The Carpet-Bag</text></navLabel><content src="text/ch%202.xhtml#start"/>
            <navPoint><navLabel><text>Inside</text></navLabel><content src="text/ch%202.xhtml#in"/></navPoint></navPoint></navMap></ncx>"#;
        let book = read(&epub(&[
            ("META-INF/container.xml", CONTAINER),
            ("OEBPS/content.opf", opf),
            ("OEBPS/toc.ncx", ncx),
            ("OEBPS/text/ch1.xhtml", "<html><body><p>Call me Ishmael. <a href='ch%202.xhtml#in'>Next</a> <a href='https://example.com'>Out</a></p></body></html>"),
            ("OEBPS/text/ch 2.xhtml", "<html><body><h2 id='start'>II</h2><p>One</p><p id='in'>Two</p></body></html>"),
        ]))
        .unwrap();
        assert_eq!(book.meta.title, "Moby-Dick");
        assert_eq!(book.meta.author, "Herman Melville");
        assert_eq!(book.meta.translator, "A. Translator");
        assert_eq!(book.meta.tags, ["sea", "classics"]);
        assert_eq!(book.meta.published, "1851");
        assert_eq!((book.meta.series.as_str(), book.meta.series_index), ("Whales", 2.0));
        assert_eq!(book.chapters.len(), 2);
        assert_eq!(book.chapters[0].title, "Loomings");
        assert_eq!(book.toc[2], TocEntry { title: "Inside".into(), chapter: 1, block: 2, depth: 1 });
        assert_eq!(book.chapters[0].blocks[0].links[0].to, Some((1, 2)));
        assert_eq!(book.chapters[0].blocks[0].links[1].to, None);
    }

    #[test]
    fn the_page_list_of_an_ncx_is_not_part_of_the_contents() {
        let ncx = r#"<ncx><navList/><pageList><navLabel><text>Pages</text></navLabel><pageTarget><navLabel><text>{10}</text></navLabel><content src="a.xhtml#p10"/></pageTarget></pageList>
            <navMap><navPoint><navLabel><text>One</text></navLabel><content src="a.xhtml"/></navPoint></navMap>
            <navList><navTarget><navLabel><text>Map</text></navLabel><content src="a.xhtml#map"/></navTarget></navList></ncx>"#;
        assert_eq!(toc_links(ncx, "toc.ncx"), [("One".to_string(), Some("a.xhtml".to_string()), 0)]);
    }

    #[test]
    fn finds_the_cover_by_its_name_when_the_metadata_names_none() {
        let opf = r#"<package><metadata><meta name="cover" content="cover-img"/></metadata><manifest>
            <item href="images/back-cover.jpg" id="image_1" media-type="image/jpeg"/>
            <item href="images/cover.jpg" id="image_0" media-type="image/jpeg"/>
            <item href="text/cover.xhtml" id="cover" media-type="application/xhtml+xml"/>
            </manifest></package>"#;
        assert_eq!(Package::parse(opf, "EPUB/content.opf").cover.as_deref(), Some("EPUB/images/cover.jpg"));
    }

    fn meta(metadata: &str) -> Meta {
        Package::parse(&format!("<package><metadata>{metadata}</metadata><manifest></manifest></package>"), "content.opf").meta
    }

    #[test]
    fn a_description_keeps_all_its_text() {
        let cases = [
            ("A tale of <i>whale</i>s at sea.", "A tale of whales at sea."),
            ("<p>First para.</p><p>Second para.</p>", "First para. Second para."),
            ("<h:p>First para.</h:p><h:p>Second para.</h:p>", "First para. Second para."),
            ("One.<br/>Two.<br/>Three.", "One. Two. Three."),
            ("&lt;p&gt;First &amp;amp; last.&lt;/p&gt;&lt;p&gt;Second para.&lt;/p&gt;", "First & last. Second para."),
            ("<![CDATA[<p>First para.</p><p>Second para.</p>]]>", "First para. Second para."),
        ];
        for (source, text) in cases {
            let meta = meta(&format!("<dc:title/><dc:description>{source}</dc:description><meta property='x'/><dc:title>A <i>Whale</i><br/>Tale</dc:title>"));
            assert_eq!((meta.description.as_str(), meta.title.as_str()), (text, "A Whale Tale"), "{source}");
        }
    }

    #[test]
    fn the_first_language_is_that_of_the_book() {
        assert_eq!(meta("<dc:language>en</dc:language><dc:language>la</dc:language>").language, "en");
    }

    #[test]
    fn the_year_is_that_of_the_publication() {
        let date = |date: &str| format!("<dc:date>{date}</dc:date>");
        let event = |event: &str, date: &str| format!("<dc:date opf:event='{event}'>{date}</dc:date>");
        let cases = [
            (date("1851-10-18"), "1851"),
            (date("c1997"), "1997"),
            (date("19/05/2004"), "2004"),
            (date("20040519"), "2004"),
            (date("200405"), "2004"),
            (date("D:20040519120000Z"), "2004"),
            (date("0101-01-01T00:00:00+00:00"), ""),
            (date("0100-12-31T17:00:00+00:00"), ""),
            (date("spring") + &date("1999"), "1999"),
            (event("modification", "2016-08-18") + &event("publication", "2003-07-01"), "2003"),
            (event("modification", "2016-08-18") + &date("2003"), "2003"),
            (event("creation", "2001") + &event("publication", "2003"), "2003"),
            (event("creation", "2001"), "2001"),
            (event("Modification", "2016-08-18"), ""),
        ];
        for (source, year) in cases {
            assert_eq!(meta(&source).published, year, "{source}");
        }
    }

    #[test]
    fn the_series_and_its_number_come_from_one_collection() {
        let collection = |id: &str, name: &str, kind: &str, position: &str| {
            let about = |property: &str, value: &str| if value.is_empty() { String::new() } else { format!("<meta refines='#{id}' property='{property}'>{value}</meta>") };
            format!("<meta id='{id}' property='belongs-to-collection'>{name}</meta>{}{}", about("collection-type", kind), about("group-position", position))
        };
        let calibre = "<meta name='calibre:series' content='Whales'/><meta name='calibre:series_index' content='3'/>";
        let cases = [
            (collection("a", "Holmes", "series", "5") + &collection("b", "Top 100", "set", "32"), "Holmes", 5.0),
            (collection("a", "Top 100", "set", "32") + &collection("b", "Holmes", "series", ""), "Holmes", 0.0),
            (collection("a", "Barsetshire", "set", "2") + &collection("b", "Top 100", "set", "32"), "Barsetshire", 2.0),
            (collection("a", "Epic", "", "2"), "Epic", 2.0),
            (collection("a", "Epic", "series", "2").replace('#', ""), "Epic", 2.0),
            (collection("a", "Epic", "", "2").replace(" refines='#a'", ""), "Epic", 2.0),
            (collection("a", "Top 100", "set", "32") + calibre, "Whales", 3.0),
            (calibre.to_string() + &collection("a", "Holmes", "series", "5"), "Holmes", 5.0),
        ];
        for (source, series, index) in cases {
            let meta = meta(&source);
            assert_eq!((meta.series.as_str(), meta.series_index), (series, index), "{source}");
        }
    }

    #[test]
    fn a_book_without_an_author_names_its_other_creators() {
        let cases = [
            ("<dc:creator opf:role='edt'>Jane Roe</dc:creator><dc:contributor opf:role='bkp'>calibre</dc:contributor>", "Jane Roe", ""),
            ("<dc:creator id='c'>Jane Roe</dc:creator><meta refines='#c' property='role'>edt</meta>", "Jane Roe", ""),
            ("<dc:creator opf:role='AUT'>Jane Roe</dc:creator><dc:creator opf:role='edt'>John Doe</dc:creator>", "Jane Roe", ""),
            ("<dc:creator id='c'>Jane Roe</dc:creator><meta refines='#c' property='role'>aut</meta><meta refines='#c' property='role'>ill</meta><dc:creator opf:role='edt'>John Doe</dc:creator>", "Jane Roe", ""),
            ("<dc:creator opf:role='trl'>Jane Roe</dc:creator>", "", "Jane Roe"),
        ];
        for (source, author, translator) in cases {
            let meta = meta(source);
            assert_eq!((meta.author.as_str(), meta.translator.as_str()), (author, translator), "{source}");
        }
    }

    #[test]
    fn pages_with_an_old_media_type_are_read() {
        for (kind, chapters) in [("application/xhtml+xml", 1), ("Application/XHTML+XML", 1), ("", 1), ("text/x-oeb1-document", 1), ("application/x-dtbook+xml", 1), ("text/xml", 1), ("application/pdf", 0), ("image/svg+xml", 0)] {
            let opf = format!("<package><manifest><item id='a' href='a.htm' media-type='{kind}'/></manifest><spine><itemref idref='a'/></spine></package>");
            let book = read(&epub(&[("META-INF/container.xml", CONTAINER), ("OEBPS/content.opf", &opf), ("OEBPS/a.htm", "<p>Call me Ishmael.</p>")])).unwrap();
            assert_eq!(book.chapters.len(), chapters, "{kind}");
        }
    }

    #[test]
    fn fonts_keep_the_order_of_the_package_file() {
        for ids in [["base", "css"], ["css", "base"], ["f1", "f2"], ["body", "title"], ["", ""]] {
            let opf = format!("<package><manifest><item id='{}' href='a.ttf'/><item id='{}' href='b.OTF'/></manifest></package>", ids[0], ids[1]);
            assert_eq!(Package::parse(&opf, "content.opf").fonts, ["a.ttf", "b.OTF"], "{ids:?}");
        }
    }

    #[test]
    fn a_first_page_picture_is_the_cover_before_a_name_that_only_holds_the_word() {
        let cover = |id: &str, name: &str, first: &str| {
            let opf = format!("<package><manifest><item id='a' href='a.xhtml' media-type='application/xhtml+xml'/><item id='p' href='front.jpg' media-type='image/jpeg'/>
                <item id='{id}' href='{name}' media-type='image/png'/></manifest><spine><itemref idref='a'/></spine></package>");
            let book = read(&epub(&[("META-INF/container.xml", CONTAINER), ("OEBPS/content.opf", &opf), ("OEBPS/a.xhtml", first), ("OEBPS/front.jpg", "first page"), (&format!("OEBPS/{name}"), "named")]));
            String::from_utf8(book.unwrap().cover.unwrap_or_default()).unwrap()
        };
        let picture = "<img src='front.jpg'/>";
        for name in ["discovery.png", "recovery-chart.png", "back-cover.png", "discover.png", "map.png"] {
            assert_eq!(cover("x", name, picture), "first page", "{name}");
        }
        for name in ["cover.png", "Cover_1.png", "front-cover.png", "bookcover.png", "coverimage.png"] {
            assert_eq!(cover("x", name, picture), "named", "{name}");
        }
        assert_eq!(cover("cover-image", "x1.png", picture), "named");
        assert_eq!(cover("cover2", "back-cover.png", picture), "first page");
        assert_eq!(cover("x", "MyCoverFinal.png", "<p>Text</p>"), "named");
    }

    #[test]
    fn a_line_break_in_a_contents_entry_parts_the_words() {
        let nav = "<nav epub:type='toc'><ol><li><a href='a.xhtml'>Chapter 1<br/>The <i>S</i>ea</a></li><li><a href='b.xhtml'><h2>Chapter 2</h2><h3>The Land</h3></a></li></ol></nav>";
        let titles: Vec<_> = toc_links(nav, "nav.xhtml").into_iter().map(|(title, ..)| title).collect();
        assert_eq!(titles, ["Chapter 1 The Sea", "Chapter 2 The Land"]);
    }

    #[test]
    fn lists_of_pages_and_figures_are_not_in_the_contents() {
        let ncx = "<ncx><docTitle><text>Moby-Dick</text></docTitle><navMap><navPoint><navLabel><text>Loomings</text></navLabel><content src='a.xhtml'/></navPoint></navMap>
            <pageList><navLabel><text>Pages</text></navLabel><pageTarget><navLabel><text>12</text></navLabel><content src='a.xhtml#p12'/></pageTarget></pageList>
            <navList><navLabel><text>Figures</text></navLabel><navTarget><navLabel><text>Figure 1</text></navLabel><content src='a.xhtml#f1'/></navTarget></navList></ncx>";
        assert_eq!(toc_links(ncx, "toc.ncx").into_iter().map(|(title, ..)| title).collect::<Vec<_>>(), ["Loomings"]);
    }

    #[test]
    fn a_part_with_no_page_of_its_own_takes_the_place_of_its_first_chapter() {
        let item = |name: &str| format!("<item id='{name}' href='{name}.xhtml' media-type='application/xhtml+xml'/>");
        let read_toc = |file: &str, toc: &str| {
            let list = if file == "nav.xhtml" { "<item id='t' href='nav.xhtml' properties='nav'/>" } else { "<item id='t' href='toc.ncx'/>" };
            let opf = format!("<package><manifest>{}{}{}{list}</manifest><spine toc='t'><itemref idref='a'/><itemref idref='b'/><itemref idref='c'/></spine></package>", item("a"), item("b"), item("c"));
            let page = |name: &str| (format!("OEBPS/{name}.xhtml"), format!("<p>{name}</p>"));
            let pages = ["a", "b", "c"].map(page);
            let mut files = vec![("META-INF/container.xml", CONTAINER), ("OEBPS/content.opf", opf.as_str())];
            files.extend(pages.iter().map(|(name, body)| (name.as_str(), body.as_str())));
            let name = format!("OEBPS/{file}");
            files.push((&name, toc));
            let book = read(&epub(&files)).unwrap();
            assert_eq!(book.chapters[0].title, "A");
            book.toc.into_iter().map(|entry| (entry.title, entry.chapter, entry.depth)).collect::<Vec<_>>()
        };
        let want = |entries: &[(&str, usize, usize)]| entries.iter().map(|(title, chapter, depth)| (title.to_string(), *chapter, *depth)).collect::<Vec<_>>();

        let nav = "<nav epub:type='toc'><h1>Contents</h1><ol>
            <li><span>Part <i>One</i></span><ol><li><a>Book One</a><ol><li><a href='a.xhtml'>A</a></li></ol></li></ol></li>
            <li><a href='gone.xhtml'>Part Two</a><ol><li><a href='gone.xhtml'>Gone</a></li><li><span>1.</span> <a href='b.xhtml'>B</a> 12<ol><li><a href='b.xhtml'>B 1</a></li></ol></li></ol></li>
            <li><span>Empty</span><ol><li><span>Nothing</span></li></ol></li><li><a href='c.xhtml'>C</a></li></ol></nav>
            <nav epub:type='page-list'><ol><li><span>Pages</span><ol><li><a href='a.xhtml'>1</a></li></ol></li></ol></nav>";
        assert_eq!(read_toc("nav.xhtml", nav), want(&[("Part One", 0, 0), ("Book One", 0, 1), ("A", 0, 2), ("Part Two", 1, 0), ("B", 1, 1), ("B 1", 1, 2), ("C", 2, 0)]));

        let nowhere = toc_links("<nav><ol><li><a href='#'>Part One</a><ol><li><a href=''>Part</a></li></ol></li></ol></nav>", "nav.xhtml");
        assert_eq!(nowhere, [("Part One".to_string(), None, 0)]);

        let point = |title: &str, src: &str, inner: &str| format!("<navPoint><navLabel><text>{title}</text></navLabel>{src}{inner}</navPoint>");
        let [a, b, c] = ["a", "b", "c"].map(|name| point(&name.to_uppercase(), &format!("<content src='{name}.xhtml'/>"), ""));
        let ncx = format!("<ncx><docTitle><text>T</text></docTitle><navMap>{}{c}</navMap></ncx>", point("Part One", "", &format!("{}{a}{b}", point("Empty", "", ""))));
        assert_eq!(read_toc("toc.ncx", &ncx), want(&[("Part One", 0, 0), ("A", 0, 1), ("B", 1, 1), ("C", 2, 0)]));
    }

    #[test]
    fn a_page_that_is_not_utf_8_is_read_in_the_encoding_it_names() {
        let opf = "<package><manifest><item id='a' href='a.xhtml' media-type='application/xhtml+xml'/></manifest><spine><itemref idref='a'/></spine></package>";
        let first = |page: &[u8]| {
            let book = read(&zipped(&[("META-INF/container.xml", CONTAINER.as_bytes()), ("OEBPS/content.opf", opf.as_bytes()), ("OEBPS/a.xhtml", page)])).unwrap();
            book.chapters[0].blocks[0].text.clone()
        };
        let cyrillic = |head: &str| first(&encoding_rs::WINDOWS_1251.encode(&format!("{head}<p>Все счастливые семьи</p>")).0);
        assert_eq!(first(b"<?xml version='1.0' encoding='iso-8859-1'?><p>caf\xE9</p>"), "café");
        assert_eq!(cyrillic("<?xml version='1.0' encoding = \"windows-1251\"?>"), "Все счастливые семьи");
        assert_eq!(cyrillic("<meta http-equiv='Content-Type' content='text/html; charset=windows-1251'/>"), "Все счастливые семьи");
        // An old name on a UTF-8 page does not count, also if one byte of the page is damaged.
        let stale = "<?xml version='1.0' encoding='iso-8859-1'?><p>“café”</p>".as_bytes();
        assert_eq!(first(stale), "“café”");
        assert_eq!(first(&[stale, b"\xFF"].concat()), "“café”");
    }

    #[test]
    fn reads_an_epub3_nav_and_refined_roles() {
        let opf = r##"<package><metadata>
            <dc:title>T</dc:title><dc:creator id="a">Leo Tolstoy</dc:creator><meta refines="#a" property="role">aut</meta>
            <dc:contributor id="t">Constance Garnett</dc:contributor><meta refines="#t" property="role">trl</meta>
            <meta property="belongs-to-collection" id="s">Epic Cycle</meta><meta refines="#s" property="group-position">2</meta>
            </metadata><manifest>
            <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
            <item id="c1" href="one.xhtml" media-type="application/xhtml+xml"/>
            <item id="img" href="cover.jpg" media-type="image/jpeg" properties="cover-image"/>
            </manifest><spine><itemref idref="c1"/></spine></package>"##;
        let nav = r#"<html><body><nav epub:type="toc"><ol><li><a href="one.xhtml">Part One</a><ol><li><a href="one.xhtml#b"><ruby>第二<rp>(</rp><rt>だいに</rt><rp>)</rp></ruby> Second</a></li></ol></li></ol></nav>
            <nav epub:type="landmarks"><ol><li><a href="one.xhtml">Start</a></li></ol></nav></body></html>"#;
        let book = read(&epub(&[
            ("META-INF/container.xml", CONTAINER),
            ("OEBPS/content.opf", opf),
            ("OEBPS/nav.xhtml", nav),
            ("OEBPS/one.xhtml", "<p>a</p><p id='b'>b</p>"),
            ("OEBPS/cover.jpg", "jpeg bytes"),
        ]))
        .unwrap();
        assert_eq!(book.meta.author, "Leo Tolstoy");
        assert_eq!(book.meta.translator, "Constance Garnett");
        assert_eq!((book.meta.series.as_str(), book.meta.series_index), ("Epic Cycle", 2.0));
        assert_eq!(book.toc.len(), 2);
        assert_eq!(book.toc[1], TocEntry { title: "第二 Second".into(), chapter: 0, block: 1, depth: 1 });
        assert_eq!(book.cover.as_deref(), Some(b"jpeg bytes".as_slice()));
    }

    #[test]
    fn resolves_same_file_fragments_and_ignores_empty_spine_or_unrefined_roles() {
        let opf = r#"<package><metadata>
            <dc:title>T</dc:title><dc:creator>Herman Melville</dc:creator><meta property="role">ill</meta>
            <meta name="calibre:series_index" content="NaN"/>
            </metadata><manifest>
            <item id="e" href="empty.xhtml" media-type="application/xhtml+xml"/>
            <item id="c1" href="text/ch1.xhtml" media-type="application/xhtml+xml"/>
            </manifest><spine><itemref idref="e"/><itemref idref="c1"/></spine></package>"#;
        let ch1 = r##"<html><body><p><a href="#fn1">Note</a> <a href="../empty.xhtml">Empty</a></p><p id="fn1">Body</p></body></html>"##;
        let book = read(&epub(&[
            ("META-INF/container.xml", CONTAINER),
            ("OEBPS/content.opf", opf),
            ("OEBPS/empty.xhtml", "<html><body></body></html>"),
            ("OEBPS/text/ch1.xhtml", ch1),
        ]))
        .unwrap();
        assert_eq!(book.meta.author, "Herman Melville");
        assert_eq!(book.meta.series_index, 0.0);
        assert_eq!(book.chapters[0].blocks[0].links[0].to, Some((0, 1)));
        assert_eq!(book.chapters[0].blocks[0].links[1].to, None);
    }

    #[test]
    fn a_page_gets_only_the_style_sheets_it_links() {
        let opf = r#"<package><manifest>
            <item id="a" href="0/a.xhtml" media-type="application/xhtml+xml"/>
            <item id="b" href="1/b.xhtml" media-type="application/xhtml+xml"/>
            <item id="c" href="1/c.xhtml" media-type="application/xhtml+xml"/>
            <item id="d" href="1/d.xhtml" media-type="application/xhtml+xml"/>
            <item id="s0" href="0/s.css" media-type="text/css"/><item id="s1" href="1/s.css" media-type="text/css"/><item id="s2" href="1/all.css" media-type="text/css"/>
            </manifest><spine><itemref idref="a"/><itemref idref="b"/><itemref idref="c"/><itemref idref="d"/></spine></package>"#;
        let body = "<body><p class='x'>One</p><p class='y'>Two</p></body>";
        let template = "<!-- <body> --><link href='t.xpgt' rel='stylesheet' type='application/vnd.adobe-page-template+xml'/>";
        let linked = |href: &str| format!("<html><head>{template}<link href='{href}' rel='stylesheet'/></head>{body}</html>");
        let book = read(&epub(&[
            ("META-INF/container.xml", CONTAINER),
            ("OEBPS/content.opf", opf),
            ("OEBPS/0/t.xpgt", "<ade:template></ade:template>"),
            ("OEBPS/0/s.css", ".x { font-style: italic }"),
            ("OEBPS/1/s.css", ".x { text-align: center } .y { display: none }"),
            ("OEBPS/1/all.css", "@charset 'utf-8'; /* both */ @import url(\"../0/s.css\");\n@import 's.css'; @import 'all.css'; .y { display: block }"),
            ("OEBPS/0/a.xhtml", &linked("s.css")),
            ("OEBPS/1/b.xhtml", &linked("s.css")),
            ("OEBPS/1/c.xhtml", &linked("all.css")),
            ("OEBPS/1/d.xhtml", &format!("<?xml-stylesheet href='../0/s.css' type='text/css'?><html>{body}</html>")),
        ]))
        .unwrap();
        let looks: Vec<_> = book.chapters.iter().map(|c| (c.blocks.len(), !c.blocks[0].marks.is_empty(), c.blocks[0].align == html::Align::Center)).collect();
        assert_eq!(looks, [(2, true, false), (1, false, true), (2, true, true), (2, true, false)]);
    }

    #[test]
    fn rules_for_print_do_not_reach_the_screen() {
        let sheets = [
            ("OEBPS/print.css", ".x { display: none }"),
            ("OEBPS/open.css", ".y { font-style: italic } @media print { .x { display: none }"),
            ("OEBPS/import.css", "@import url('print.css') print; @import 'print.css' speech; @import url(all.css) screen;"),
            ("OEBPS/all.css", ".x { text-align: center }"),
        ];
        let body = "<p class='x'>One</p>";
        let all = "<link rel='stylesheet' href='all.css'/>";
        let pages = [
            format!("<html><head><link rel='stylesheet' media='print' href='print.css'/><style media='print'>@import 'print.css';</style>{all}</head><body>{body}</body></html>"),
            format!("<html><head><link rel='stylesheet' href='open.css'/>{all}</head><body>{body}</body></html>"),
            format!("<html><head><link rel='stylesheet' href='import.css'/></head><body>{body}</body></html>"),
            "<?xml-stylesheet href='print.css' media='print'?><?xml-stylesheet href='all.css'?><h:html><h:body><h:p class='x'>One</h:p></h:body></h:html>".to_string(),
        ];
        for page in &pages {
            let opf = r#"<package><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="a"/></spine></package>"#;
            let files = [("META-INF/container.xml", CONTAINER), ("OEBPS/content.opf", opf), ("OEBPS/a.xhtml", page.as_str())];
            let book = read(&epub(&[&files[..], &sheets].concat())).unwrap();
            assert_eq!(book.chapters[0].blocks[0].align, html::Align::Center, "{page}");
        }
    }
    #[test]
    fn a_damaged_page_keeps_its_place_and_a_missing_one_has_none() {
        let opf = r#"<package><manifest>
            <item id="a" href="a.xhtml" media-type="application/xhtml+xml"/><item id="b" href="b.xhtml" media-type="application/xhtml+xml"/>
            <item id="c" href="c.xhtml" media-type="application/xhtml+xml"/><item id="d" href="d.xhtml" media-type="application/xhtml+xml"/>
            </manifest><spine><itemref idref="a"/><itemref idref="b"/><itemref idref="c"/><itemref idref="d"/></spine></package>"#;
        let mut file = epub(&[("META-INF/container.xml", CONTAINER), ("OEBPS/content.opf", opf), ("OEBPS/a.xhtml", "<p>First</p>"), ("OEBPS/b.xhtml", "<p>Broken</p>"), ("OEBPS/d.xhtml", "<p>Last</p>")]);
        let entry = file.windows(13).position(|name| name == b"OEBPS/b.xhtml").unwrap();
        file[entry + 13..entry + 17].fill(0xFF);
        let book = read(&file).unwrap();
        assert_eq!(book.chapters.iter().map(|c| c.blocks[0].text.as_str()).collect::<Vec<_>>(), ["First", "Ribbon could not read this part of the book.", "Last"]);
    }

    #[test]
    fn links_find_files_and_ids_with_unusual_names() {
        let opf = r#"<package><manifest>
            <item id="a" href="C%23.xhtml" media-type="application/xhtml+xml"/>
            <item id="b" href="b.xhtml" media-type="application/xhtml+xml"/>
            <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
            </manifest><spine toc="ncx"><itemref idref="a"/><itemref idref="b"/></spine></package>"#;
        let links = ["C%23.xhtml#t", "C%23.xhtml", "#caf%C3%A9", "#café", "#x%20y", "#fn:1", "b.xhtml#fn:1", "https://example.com/a#b"];
        let anchors: String = links.iter().map(|href| format!("<a href='{href}'>go</a> ")).collect();
        let points: String = links.iter().map(|href| format!("<navPoint><navLabel><text>{href}</text></navLabel><content src='{href}'/></navPoint>")).collect();
        let book = read(&epub(&[
            ("META-INF/container.xml", CONTAINER),
            ("OEBPS/content.opf", opf),
            ("OEBPS/toc.ncx", &format!("<ncx><navMap>{}</navMap></ncx>", points.replace("src='#", "src='b.xhtml#"))),
            ("OEBPS/C#.xhtml", "<p>One <a href='#t'>down</a></p><p id='t'>Two</p>"),
            ("OEBPS/b.xhtml", &format!("<p>{anchors}</p><p id='café'>1</p><p id='x%20y'>2</p><p id='fn:1'>3</p>")),
        ]))
        .unwrap();
        let places = [Some((0, 1)), Some((0, 0)), Some((1, 1)), Some((1, 1)), Some((1, 2)), Some((1, 3)), Some((1, 3)), None];
        assert_eq!(book.chapters[1].blocks[0].links.iter().map(|link| link.to).collect::<Vec<_>>(), places);
        assert_eq!(book.toc.iter().map(|entry| Some((entry.chapter, entry.block))).collect::<Vec<_>>(), places[..7]);
        assert_eq!(book.chapters[0].blocks[0].links[0].to, Some((0, 1)));
    }

    #[test]
    fn a_locked_book_is_an_error() {
        let opf = r#"<package><manifest><item id="a" href="a%201.xhtml" media-type="application/xhtml+xml"/><item id="b" href="gone.xhtml" media-type="application/xhtml+xml"/></manifest>
            <spine><itemref idref="a"/><itemref idref="b"/></spine></package>"#;
        let list = |file: &str| format!("<encryption xmlns:enc='http://www.w3.org/2001/04/xmlenc#'><enc:EncryptedData><enc:CipherData><enc:CipherReference URI='{file}'/></enc:CipherData></enc:EncryptedData></encryption>");
        let open = |file: &str, page: &[u8]| {
            let files: [(&str, &[u8]); 4] = [("META-INF/container.xml", CONTAINER.as_bytes()), ("META-INF/encryption.xml", &list(file).into_bytes()), ("OEBPS/content.opf", opf.as_bytes()), ("OEBPS/a 1.xhtml", page)];
            read(&zipped(&files))
        };
        assert!(open("OEBPS/a%201.xhtml", b"\x9C\xF1\x02\xE8").unwrap_err().contains("DRM"));
        assert!(open("OEBPS/a%201.xhtml", b"<p>Unlocked</p>").is_ok());
        assert!(open("OEBPS/font.ttf", b"<p>Text</p>").is_ok());
        assert!(open("OEBPS/gone.xhtml", b"<p>Text</p>").is_ok());
    }

    #[test]
    fn reads_package_files_with_namespace_prefixes() {
        let opf = r#"<opf:package><opf:metadata><dc:title>T</dc:title><opf:meta name="calibre:series" content="S"/></opf:metadata><opf:manifest>
            <opf:item id="a" href="a.xhtml" media-type="application/xhtml+xml"/><opf:item id="n" href="toc.xml" media-type="application/x-dtbncx+xml"/>
            </opf:manifest><opf:spine toc="n"><opf:itemref idref="a"/></opf:spine></opf:package>"#;
        let book = read(&epub(&[
            ("META-INF/container.xml", r#"<c:container><c:rootfiles><c:rootfile full-path="content.opf"/></c:rootfiles></c:container>"#),
            ("content.opf", opf),
            ("toc.xml", "<n:ncx><n:navMap><n:navPoint><n:navLabel><n:text>One</n:text></n:navLabel><n:content src='a.xhtml'/></n:navPoint></n:navMap></n:ncx>"),
            ("a.xhtml", "<p>Text</p>"),
        ]))
        .unwrap();
        assert_eq!((book.meta.title.as_str(), book.meta.series.as_str(), book.chapters.len()), ("T", "S", 1));
        assert_eq!(book.toc, [TocEntry { title: "One".into(), chapter: 0, block: 0, depth: 0 }]);
        let opf = "<ns0:package><ns0:metadata><dc:creator ns0:role='trl'>Jane Roe</dc:creator><dc:date ns0:event='modification'>2016</dc:date></ns0:metadata></ns0:package>";
        let meta = Package::parse(opf, "content.opf").meta;
        assert_eq!((meta.author.as_str(), meta.translator.as_str(), meta.published.as_str()), ("", "Jane Roe", ""));
    }

    #[test]
    fn scrambled_fonts_come_back() {
        let font: Vec<u8> = b"OTTO".iter().copied().chain((0..2000).map(|i| i as u8)).collect();
        let ids = ["other".to_string(), "abc".to_string(), "urn:uuid:00112233-4455-6677-8899-aabbccddeeff".to_string()];
        let scrambled = |key: &[u8], length: usize| font.iter().enumerate().map(|(i, byte)| if i < length { byte ^ key[i % key.len()] } else { *byte }).collect::<Vec<u8>>();
        let sha1_of_abc = 0xA999_3E36_4706_816A_BA3E_2571_7850_C26C_u128.to_be_bytes().into_iter().chain(0x9CD0_D89D_u32.to_be_bytes()).collect::<Vec<u8>>();
        assert!(unscramble(font.clone(), &ids) == font);
        assert!(unscramble(scrambled(&sha1_of_abc, 1040), &ids) == font);
        assert!(unscramble(scrambled(&0x0011_2233_4455_6677_8899_AABB_CCDD_EEFF_u128.to_be_bytes(), 1024), &ids) == font);
        assert!(unscramble(b"none".to_vec(), &ids) == b"none");
    }

    #[test]
    fn an_id_after_the_last_text_of_a_file_leads_to_the_next_file() {
        let opf = r#"<package><manifest>
            <item id="c0" href="c0.xhtml"/><item id="c1" href="c1.xhtml"/><item id="c2" href="c2.xhtml"/><item id="c3" href="c3.xhtml"/>
            </manifest><spine><itemref idref="c0"/><itemref idref="c1"/><itemref idref="c2"/><itemref idref="c3"/></spine></package>"#;
        let links = ["c0.xhtml#blank", "c1.xhtml#in", "c1.xhtml#next", "c1.xhtml#none", "c2.xhtml#blank", "c2.xhtml", "c3.xhtml#end"].map(|href| format!("<a href='{href}'>{href}</a>")).concat();
        let book = read(&epub(&[
            ("META-INF/container.xml", CONTAINER),
            ("OEBPS/content.opf", opf),
            ("OEBPS/c0.xhtml", "<p><a id='blank'></a></p>"),
            ("OEBPS/c1.xhtml", &format!("<p>One</p><p id='in'>{links}</p><p><a id='next'></a></p>")),
            ("OEBPS/c2.xhtml", "<p id='blank'></p>"),
            ("OEBPS/c3.xhtml", "<h2>Two</h2><p>Last</p><p id='end'></p>"),
        ]))
        .unwrap();
        let to: Vec<_> = book.chapters[0].blocks[1].links.iter().map(|link| link.to).collect();
        assert_eq!(to, [Some((0, 0)), Some((0, 1)), Some((1, 0)), Some((0, 0)), Some((1, 0)), None, Some((1, 1))]);
    }

    #[test]
    fn a_chapter_takes_its_title_from_the_entry_for_its_own_file() {
        let opf = r#"<package><manifest>
            <item id="nav" href="nav.xhtml" properties="nav"/><item id="c0" href="c0.xhtml"/><item id="c1" href="c1.xhtml"/><item id="c2" href="c2.xhtml"/>
            </manifest><spine><itemref idref="c0"/><itemref idref="c1"/><itemref idref="c2"/></spine></package>"#;
        let book = read(&epub(&[
            ("META-INF/container.xml", CONTAINER),
            ("OEBPS/content.opf", opf),
            ("OEBPS/nav.xhtml", r#"<nav epub:type="toc"><a href="c0.xhtml#part">Part</a><a href="c1.xhtml">One</a><a href="c1.xhtml#two">Two</a></nav>"#),
            ("OEBPS/c0.xhtml", "<div id='part'></div>"),
            ("OEBPS/c1.xhtml", "<p>One</p><p id='two'></p>"),
            ("OEBPS/c2.xhtml", "<p>Two</p>"),
        ]))
        .unwrap();
        assert_eq!(book.chapters.iter().map(|chapter| chapter.title.as_str()).collect::<Vec<_>>(), ["One", "Two"]);
        assert_eq!(book.toc.iter().map(|entry| (entry.chapter, entry.block)).collect::<Vec<_>>(), [(0, 0), (0, 0), (1, 0)]);
    }

    #[test]
    fn notes_in_files_of_their_own_are_one_chapter() {
        let opf = r#"<package><manifest>
            <item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
            <item id="n1" href="n1.xhtml" media-type="application/xhtml+xml"/>
            <item id="n2" href="n2.xhtml" media-type="application/xhtml+xml"/>
            </manifest><spine><itemref idref="c1"/><itemref idref="n1"/><itemref idref="n2"/></spine></package>"#;
        let book = read(&epub(&[
            ("META-INF/container.xml", CONTAINER),
            ("OEBPS/content.opf", opf),
            ("OEBPS/ch1.xhtml", "<p>One<a href='n1.xhtml#a'>*</a> and two<a href='n2.xhtml'>†</a>.</p>"),
            ("OEBPS/n1.xhtml", "<p id='a'><a href='ch1.xhtml'>*</a> The first note.</p><p>More of it.</p>"),
            ("OEBPS/n2.xhtml", "<p><a href='ch1.xhtml'>†</a> The second note.</p>"),
        ]))
        .unwrap();
        let notes: Vec<_> = book.chapters[1].blocks.iter().map(|b| (b.text.as_str(), b.spaced)).collect();
        assert_eq!(book.chapters.len(), 2);
        assert_eq!(notes, [("* The first note.", false), ("More of it.", false), ("† The second note.", true)]);
        let to: Vec<_> = book.chapters[0].blocks[0].links.iter().map(|link| link.to).collect();
        assert_eq!(to, [Some((1, 0)), Some((1, 2))]);
        assert_eq!(book.chapters[1].blocks[2].links[0].to, Some((0, 0)));
    }

    #[test]
    fn a_note_starts_with_a_linked_number_and_not_a_word() {
        let starts_note = |mark: &str| is_note(&html::blocks(&format!("<p><a href='#a'>{mark}</a> Text.</p>")).blocks);
        for mark in ["9", "<sup>9</sup>", "<sup>10</sup>", "<sup>1048</sup>", "[100]", "(100)", "†", "***"] {
            assert!(starts_note(mark), "{mark}");
        }
        for word in ["Notes", "[Back]", "第一章", "12345"] {
            assert!(!starts_note(word), "{word}");
        }
    }
}
