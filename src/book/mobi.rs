//! Mobipocket and Kindle Format 8 (AZW3): a Palm database whose first record is a header and
//! whose next records hold one long run of HTML, compressed a record at a time.

use super::html::{self, Token};
use super::{Book, Chapter, ImageStore, Meta, TocEntry, read_parts, sheets, unread, year};
use crate::hash::FastMap;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;

const EXTH_AUTHOR: u32 = 100;
const EXTH_DESCRIPTION: u32 = 103;
const EXTH_SUBJECT: u32 = 105;
const EXTH_DATE: u32 = 106;
const EXTH_COVER: u32 = 201;
const EXTH_TITLE: u32 = 503;
const EXTH_LANGUAGE: u32 = 524;
const NO_RECORD: usize = 0xFFFF_FFFF;

fn be16(data: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?) as usize)
}

fn be32(data: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize)
}

/// An entry of an index: its name and the numbers of each of its tags.
type Entry<'a> = (&'a str, FastMap<u8, Vec<usize>>);

struct File<'a> {
    data: &'a [u8],
    starts: Vec<usize>,
    compression: usize,
    text_records: usize,
    utf8: bool,
    version: usize,
    first_image: usize,
    huff: (usize, usize),
    fragments: usize,
    skeletons: usize,
    language: usize,
    trailers: usize,
    name: String,
    exth: Vec<(u32, &'a [u8])>,
}

impl<'a> File<'a> {
    fn parse(data: &'a [u8]) -> Result<File<'a>, String> {
        let bad = || "Not a Kindle or Mobipocket file.".to_string();
        if data.get(60..68) != Some(b"BOOKMOBI") {
            return Err(bad());
        }
        let count = be16(data, 76).ok_or_else(bad)?;
        let starts: Vec<usize> = (0..count).filter_map(|i| be32(data, 78 + 8 * i)).collect();
        let head = starts.first().and_then(|s| data.get(*s..starts.get(1).copied().unwrap_or(data.len()))).ok_or_else(bad)?;
        if be16(head, 12).ok_or_else(bad)? != 0 {
            return Err("This book is locked with DRM, so Ribbon cannot open it.".into());
        }
        let length = be32(head, 20).unwrap_or(0);
        let word = |at: usize| be32(head, at).filter(|_| at + 4 <= 16 + length);
        let utf8 = word(28) == Some(65001);
        let name = word(84).zip(word(88)).and_then(|(at, len)| head.get(at..at + len)).map(|n| label(n, utf8)).unwrap_or_default();
        let mut exth = Vec::new();
        let at = 16 + length;
        if word(128).is_some_and(|flags| flags & 0x40 != 0) && head.get(at..at + 4) == Some(b"EXTH") {
            let mut at = at + 12;
            for _ in 0..be32(head, at - 4).unwrap_or(0) {
                let (Some(kind), Some(size)) = (be32(head, at), be32(head, at + 4)) else { break };
                let Some(value) = head.get(at + 8..at + size.max(8)) else { break };
                exth.push((kind as u32, value));
                at += size.max(8);
            }
        }
        Ok(File {
            data,
            compression: be16(head, 0).ok_or_else(bad)?,
            text_records: be16(head, 8).ok_or_else(bad)?,
            utf8,
            version: word(36).unwrap_or(0),
            first_image: word(108).unwrap_or(NO_RECORD),
            huff: (word(112).unwrap_or(0), word(116).unwrap_or(0)),
            fragments: word(248).unwrap_or(NO_RECORD),
            skeletons: word(252).unwrap_or(NO_RECORD),
            language: word(92).unwrap_or(0) & 0xFF,
            trailers: if length >= 0xE4 { be16(head, 0xF2).unwrap_or(0) } else { 0 },
            starts,
            name,
            exth,
        })
    }

    fn record(&self, i: usize) -> Option<&'a [u8]> {
        let end = self.starts.get(i + 1).copied().unwrap_or(self.data.len());
        self.data.get(*self.starts.get(i)?..end)
    }

    fn exth(&self, kind: u32) -> impl Iterator<Item = String> + '_ {
        self.exth.iter().filter(move |(k, _)| *k == kind).map(|(_, value)| label(value, self.utf8))
    }

    fn text(&self) -> Result<Vec<u8>, String> {
        let mut huff = (self.compression == 17480).then(|| Huff::load(self)).transpose()?;
        let mut out = Vec::with_capacity(self.text_records.saturating_mul(4096));
        for i in 1..=self.text_records {
            let Some(record) = self.record(i) else { break };
            let record = &record[..record.len() - trailing(record, self.trailers).min(record.len())];
            match (self.compression, &mut huff) {
                (1, _) => out.extend_from_slice(record),
                (2, _) => unpack(record, &mut out),
                (_, Some(huff)) => huff.unpack_into(record, 0, &mut out),
                _ => return Err("This book is compressed in a way Ribbon does not know.".into()),
            }
        }
        Ok(out)
    }

    fn index(&self, number: usize) -> Option<Vec<Entry<'a>>> {
        let first = self.record(number).filter(|r| r.starts_with(b"INDX"))?;
        let at = be32(first, 4)?;
        let (size, controls) = (be32(first, at + 4)?, be32(first, at + 8)?);
        let table = first.get(at..at + size).filter(|t| t.starts_with(b"TAGX"))?.get(12..)?;
        let mut entries = Vec::new();
        for i in 1..=be32(first, 24)? {
            let record = self.record(number + i)?;
            let places = be32(record, 20)? + 4;
            for n in 0..be32(record, 24)? {
                let entry = record.get(be16(record, places + 2 * n)?..)?;
                let (name, numbers) = entry.get(1..)?.split_at_checked(*entry.first()? as usize)?;
                entries.push((std::str::from_utf8(name).ok()?, tags(table, controls, numbers)?));
            }
        }
        Some(entries)
    }

    /// The text of a KF8 file with each page in one piece. The file holds the outer tags of a page first, and then
    /// the fragments that go inside them. A page whose table is damaged stays as it is stored.
    fn joined(&self, text: &[u8]) -> Option<Vec<u8>> {
        let mut fragments = self.index(self.fragments)?.into_iter();
        let mut out = Vec::with_capacity(text.len());
        for (_, skeleton) in self.index(self.skeletons)? {
            let count = *skeleton.get(&1)?.first()?;
            let &[start, length, ..] = skeleton.get(&6)?.as_slice() else { return None };
            if start != out.len() {
                return None;
            }
            let mut end = start + length;
            let mut page = Some(text.get(start..end)?.to_vec());
            for (name, fragment) in fragments.by_ref().take(count) {
                let length = *fragment.get(&6)?.get(1)?;
                let part = text.get(end..end + length)?;
                end += length;
                let at = name.parse::<usize>().ok().and_then(|at| at.checked_sub(start));
                page = page.zip(at).filter(|(page, at)| page.get(..*at).is_some_and(|before| !in_tag(before))).map(|(mut page, at)| {
                    page.splice(at..at, part.iter().copied());
                    page
                });
            }
            out.extend(page.as_deref().unwrap_or(&text[start..end]));
        }
        out.extend(&text[out.len()..]);
        Some(out)
    }
}

fn in_tag(before: &[u8]) -> bool {
    before.iter().rev().find(|b| matches!(b, b'<' | b'>')) == Some(&b'<')
}

/// The numbers of each tag of an index entry. The first bytes of the entry say how many numbers each tag has.
fn tags(table: &[u8], controls: usize, entry: &[u8]) -> Option<FastMap<u8, Vec<usize>>> {
    let (mut control, mut at) = (0, controls);
    let mut counts = Vec::new();
    for tag in table.chunks_exact(4) {
        let (name, each, mask) = (tag[0], tag[1] as usize, tag[2]);
        if tag[3] == 1 {
            control += 1;
            continue;
        }
        let bits = entry.get(control)? & mask;
        if bits == mask && mask.count_ones() > 1 {
            // All bits set: the size of the numbers in bytes comes first.
            counts.push((name, usize::MAX, number(entry, &mut at)?));
        } else if bits != 0 {
            counts.push((name, (bits >> mask.trailing_zeros()) as usize * each, usize::MAX));
        }
    }
    let mut found = FastMap::default();
    for (name, count, size) in counts {
        let (from, mut numbers) = (at, Vec::new());
        while numbers.len() < count && at - from < size {
            numbers.push(number(entry, &mut at)?);
        }
        found.insert(name, numbers);
    }
    Some(found)
}

/// A number in groups of seven bits. The last group has its high bit set.
fn number(entry: &[u8], at: &mut usize) -> Option<usize> {
    let mut value = 0;
    for _ in 0..5 {
        let byte = *entry.get(*at)? as usize;
        *at += 1;
        value = value << 7 | (byte & 0x7F);
        if byte & 0x80 != 0 {
            return Some(value);
        }
    }
    None
}

/// How many bytes at the end of a text record are not text. Each set bit of `flags` above the
/// lowest is one entry whose length is written backwards at its end; the lowest bit is the rest
/// of a character cut by the record's edge.
fn trailing(record: &[u8], flags: usize) -> usize {
    let entry = |size: usize| {
        let (mut size, mut shift, mut length) = (size, 0, 0);
        while size > 0 {
            let byte = record[size - 1] as usize;
            length |= (byte & 0x7F) << shift;
            shift += 7;
            size -= 1;
            if byte & 0x80 != 0 || shift >= 28 {
                break;
            }
        }
        length
    };
    let mut cut = 0;
    let mut rest = flags >> 1;
    while rest != 0 {
        if rest & 1 != 0 {
            cut += entry(record.len().saturating_sub(cut));
        }
        rest >>= 1;
    }
    if flags & 1 != 0 && cut < record.len() {
        cut += (record[record.len() - cut - 1] as usize & 3) + 1;
    }
    cut
}

/// PalmDOC compression: literals, a space joined to a letter, and copies from the last 2 KB.
fn unpack(record: &[u8], out: &mut Vec<u8>) {
    let len = record.len();
    let mut i = 0;
    while i < len {
        let c = record[i];
        i += 1;
        match c {
            1..=8 => {
                let end = (i + c as usize).min(len);
                out.extend_from_slice(&record[i..end]);
                i = end;
            }
            0 | 9..=0x7F => out.push(c),
            0xC0..=0xFF => {
                out.push(b' ');
                out.push(c ^ 0x80);
            }
            0x80..=0xBF => {
                if i >= len {
                    break;
                }
                let next = record[i];
                i += 1;
                let pair = (c as usize) << 8 | next as usize;
                let (back, length) = ((pair >> 3) & 0x7FF, (pair & 7) + 3);
                if back == 0 || back > out.len() {
                    continue;
                }
                let start = out.len() - back;
                if back >= length {
                    out.extend_from_within(start..start + length);
                } else {
                    for j in 0..length {
                        let b = out[start + j];
                        out.push(b);
                    }
                }
            }
        }
    }
}

struct Huff {
    quick: Vec<(usize, bool, u64)>,
    least: [u64; 33],
    most: [u64; 33],
    phrases: Vec<(Vec<u8>, bool)>,
}

impl Huff {
    fn load(file: &File) -> Result<Huff, String> {
        let bad = || "This book's compression tables are damaged.".to_string();
        let table = file.record(file.huff.0).filter(|t| t.starts_with(b"HUFF")).ok_or_else(bad)?;
        let (first, second) = (be32(table, 8).ok_or_else(bad)?, be32(table, 12).ok_or_else(bad)?);
        let quick = (0..256).map(|i| {
            let v = be32(table, first + 4 * i).unwrap_or(0) as u64;
            let length = (v & 0x1F) as usize;
            (length, v & 0x80 != 0, (((v >> 8) + 1) << (32 - length.clamp(1, 32))) - 1)
        }).collect();
        let (mut least, mut most) = ([0; 33], [0; 33]);
        for length in 1..=32 {
            let at = second + 8 * (length - 1);
            least[length] = (be32(table, at).unwrap_or(0) as u64) << (32 - length);
            most[length] = ((be32(table, at + 4).unwrap_or(0) as u64 + 1) << (32 - length)) - 1;
        }
        let mut phrases = Vec::new();
        for i in 1..file.huff.1 {
            let cdic = file.record(file.huff.0 + i).filter(|c| c.starts_with(b"CDIC")).ok_or_else(bad)?;
            let (total, bits) = (be32(cdic, 8).ok_or_else(bad)?, be32(cdic, 12).ok_or_else(bad)?);
            for n in 0..(1usize << bits.min(16)).min(total.saturating_sub(phrases.len())) {
                let at = 16 + be16(cdic, 16 + 2 * n).ok_or_else(bad)?;
                let length = be16(cdic, at).ok_or_else(bad)?;
                let phrase = cdic.get(at + 2..at + 2 + (length & 0x7FFF)).ok_or_else(bad)?;
                phrases.push((phrase.to_vec(), length & 0x8000 != 0));
            }
        }
        Ok(Huff { quick, least, most, phrases })
    }

    fn unpack_into(&mut self, data: &[u8], depth: usize, out: &mut Vec<u8>) {
        const MAX_OUTPUT: usize = 64 * 1024 * 1024;
        let mut left = data.len() as i64 * 8;
        let window = |at: usize| -> u64 {
            let mut buf = [0u8; 8];
            let avail = data.len().saturating_sub(at).min(8);
            if avail > 0 {
                buf[..avail].copy_from_slice(&data[at..at + avail]);
            }
            u64::from_be_bytes(buf)
        };
        let (mut at, mut bits, mut x) = (0usize, 32i64, window(0));
        while depth < 32 && out.len() < MAX_OUTPUT {
            if bits <= 0 {
                at += 4;
                if at > data.len() {
                    break;
                }
                x = window(at);
                bits += 32;
            }
            let code = (x >> bits) & 0xFFFF_FFFF;
            let (mut length, last, mut most) = self.quick[(code >> 24) as usize];
            if !last {
                while length < 32 && code < self.least[length] {
                    length += 1;
                }
                most = self.most[length];
            }
            bits -= length as i64;
            left -= length as i64;
            if left < 0 || length == 0 {
                break;
            }
            let index = (most.wrapping_sub(code) >> (32 - length)) as usize;
            let Some((_, plain)) = self.phrases.get(index) else { break };
            if *plain {
                out.extend_from_slice(&self.phrases[index].0);
            } else {
                let raw = std::mem::take(&mut self.phrases[index].0);
                let mut expanded = Vec::with_capacity(raw.len() * 2);
                self.unpack_into(&raw, depth + 1, &mut expanded);
                out.extend_from_slice(&expanded);
                self.phrases[index] = (expanded, true);
            }
        }
    }
}

pub fn read(bytes: Vec<u8>) -> Result<Book, String> {
    let file = File::parse(&bytes)?;
    let raw = file.text()?;
    // In a KF8 file the style sheets follow the text in the same stream; a table says where each one is.
    // A file with an old copy and a KF8 copy of the book has this table too, but only the old copy, which is first, is read.
    let table = (0..file.starts.len()).filter_map(|i| file.record(i)).find(|r| file.version == 8 && r.starts_with(b"FDST"));
    let flow = |number: u32| {
        let at = be32(table?, 4)? + 8 * number as usize;
        Some((be32(table?, at)?, be32(table?, at + 4)?))
    };
    let end = flow(0).map(|(_, end)| end);
    let kf8 = end.is_some();
    let body = &raw[..end.unwrap_or(raw.len()).min(raw.len())];
    let joined = if kf8 { file.joined(body) } else { None };
    let body = joined.as_deref().unwrap_or(body);
    let text = decode_bytes(body, file.utf8);
    let valid_utf8 = file.utf8 && matches!(text, Cow::Borrowed(_));
    let first = |kind: u32| file.exth(kind).next().unwrap_or_default();
    let meta = Meta {
        title: Some(first(EXTH_TITLE)).filter(|t| !t.is_empty()).unwrap_or_else(|| file.name.clone()),
        author: file.exth(EXTH_AUTHOR).collect::<Vec<_>>().join(", "),
        description: html::squash(&html::blocks(&first(EXTH_DESCRIPTION)).blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>().join(" ")),
        published: year(&first(EXTH_DATE)),
        language: Some(first(EXTH_LANGUAGE)).filter(|l| !l.is_empty()).unwrap_or_else(|| match file.language {
            // The low byte of a Windows locale. A language that is not English must not be hyphenated as English.
            0 => "",
            9 => "en",
            _ => "und",
        }.to_string()),
        tags: file.exth(EXTH_SUBJECT).collect(),
        ..Meta::default()
    };
    let cover = file.exth.iter().find(|(kind, _)| *kind == EXTH_COVER).and_then(|(_, value)| be32(value, 0)).and_then(|at| file.record(file.first_image.checked_add(at)?));
    let flow_named = |name: &str| {
        let (from, to) = flow(u32::from_str_radix(name.strip_prefix("kindle:flow:")?.split('?').next()?, 32).ok()?)?;
        Some(decode_bytes(raw.get(from..to)?, file.utf8).into_owned())
    };
    let base = if kf8 { html::Styles::parse_kf8("") } else { html::Styles::mobi7() };
    let sheet_named: fn(&str, &str) -> String = |_, address| address.to_string();
    let pages: Vec<(usize, &str, Vec<String>)> = parts(&text, kf8)
        .into_iter()
        .map(|(from, to)| (from, &text[from..to], if kf8 { sheets::linked(&text[from..to], "", sheet_named, &base) } else { Vec::new() }))
        .collect();
    let styles = sheets::styles(pages.iter().map(|(.., linked)| linked.as_slice()), sheet_named, &base, flow_named);
    let parsed = read_parts(&pages, |(_, page, linked)| html::read_with(page, &styles[linked.as_slice()], |name| name));
    let read: Vec<(usize, html::Parsed)> = pages.iter().zip(parsed).map(|((from, page, _), parsed)| (*from, parsed.unwrap_or_else(|| {
        let mut gap = unread();
        gap.ends = vec![page.len()];
        gap
    }))).collect();
    let usual = html::usual(read.iter().map(|(_, parsed)| parsed));
    let images = ImageStore::mobi(file.first_image, file.starts.iter().map(|&s| s as u64).collect(), bytes.len() as u64);
    // Mobipocket indents each paragraph that does not say otherwise.
    let indented = if kf8 { usual.indented } else { !mostly_flat(read.iter().flat_map(|(_, parsed)| &parsed.blocks)) };
    let mut book = Book { meta, cover: cover.map(<[u8]>::to_vec), images, indented, ..Book::default() };

    let mut placed: Vec<(usize, usize)> = Vec::new();
    for (from, mut parsed) in read {
        parsed.settle(&usual);
        if parsed.blocks.is_empty() {
            continue;
        }
        for block in &mut parsed.blocks {
            block.image = block.image.take().and_then(|src| record(&src).or_else(|| in_svg(&flow_named(&src)?)));
        }
        placed.extend(parsed.ends.iter().map(|end| (from + end, book.chapters.len())));
        book.chapters.push(Chapter { title: String::new(), blocks: parsed.blocks });
    }
    if kf8 {
        return Ok(book);
    }
    // An old file's links and contents page point at byte positions in the markup as stored.
    let toc_at = toc_filepos(&text).map(|at| {
        if valid_utf8 {
            at
        } else {
            *decoded_offsets(body, file.utf8, std::iter::once(at)).get(&at).unwrap_or(&at)
        }
    });
    let contents = toc_at.map_or_else(Vec::new, |at| toc_links_at(&text, at));
    let stored = |link: &html::Link| link.href.strip_prefix("filepos:").and_then(|at| at.parse::<usize>().ok());
    let shifted = if valid_utf8 {
        BTreeMap::new()
    } else {
        let wanted = book.chapters.iter().flat_map(|c| &c.blocks).flat_map(|b| &b.links).filter_map(stored).chain(contents.iter().map(|c| c.1));
        decoded_offsets(body, file.utf8, wanted)
    };
    let find = |filepos: usize| {
        let filepos = *shifted.get(&filepos).unwrap_or(&filepos);
        let at = placed.partition_point(|(end, _)| *end <= filepos).min(placed.len().checked_sub(1)?);
        let chapter = placed[at].1;
        Some((chapter, at - placed.partition_point(|(_, c)| *c < chapter)))
    };
    for link in book.chapters.iter_mut().flat_map(|c| &mut c.blocks).flat_map(|b| &mut b.links) {
        link.to = stored(link).and_then(find);
    }
    for (title, filepos) in contents {
        if let Some((chapter, block)) = find(filepos) {
            book.toc.push(TocEntry { title, chapter, block, depth: 0 });
        }
    }
    Ok(book)
}

/// Whether most of the text stands in paragraphs that ask for no indent.
fn mostly_flat<'a>(blocks: impl Iterator<Item = &'a html::Block>) -> bool {
    let (mut flat, mut all) = (0, 0);
    for block in blocks.filter(|block| block.kind == html::Kind::Para) {
        all += block.text.len();
        flat += if block.unindented { block.text.len() } else { 0 };
    }
    2 * flat > all
}

fn decode_bytes(bytes: &[u8], utf8: bool) -> Cow<'_, str> {
    if utf8 {
        String::from_utf8_lossy(bytes)
    } else {
        encoding_rs::WINDOWS_1252.decode_without_bom_handling(bytes).0
    }
}

/// A name in the header. Accents that are valid UTF-8 are not Windows-1252 by chance.
fn label(bytes: &[u8], utf8: bool) -> String {
    decode_bytes(bytes, utf8 || std::str::from_utf8(bytes).is_ok()).into_owned()
}

fn win1252_extra(byte: u8) -> usize {
    if byte < 0x80 {
        return 0;
    }
    // 0x80..=0x9F hold Euro, smart quotes, dashes, ellipsis, etc. (mostly 3-byte UTF-8, some 2-byte);
    // 0xA0..=0xFF are U+00A0..=U+00FF (all 2-byte UTF-8 -> +1 byte).
    const LOW: [u8; 32] = [
        2, 1, 2, 1, 2, 2, 2, 2, 1, 2, 1, 2, 1, 1, 1, 1,
        1, 2, 2, 2, 2, 2, 2, 2, 1, 2, 1, 2, 1, 1, 1, 1,
    ];
    if byte < 0xA0 { LOW[(byte - 0x80) as usize] as usize } else { 1 }
}

fn decoded_offsets(stored: &[u8], utf8: bool, wanted: impl Iterator<Item = usize>) -> BTreeMap<usize, usize> {
    if utf8 && std::str::from_utf8(stored).is_ok() {
        return BTreeMap::new();
    }
    let mut out: BTreeMap<usize, usize> = wanted.map(|at| (at, 0)).collect();
    if out.is_empty() {
        return out;
    }
    if utf8 {
        // Invalid UTF-8 sequences become 3-byte U+FFFD under `from_utf8_lossy`.
        let mut keys = out.iter_mut().peekable();
        let (mut raw_pos, mut dec_pos) = (0usize, 0usize);
        for chunk in stored.utf8_chunks() {
            let valid_end = raw_pos + chunk.valid().len();
            while let Some(pair) = keys.peek_mut() {
                let at = *pair.0;
                if at > valid_end {
                    break;
                }
                *pair.1 = dec_pos + (at - raw_pos);
                keys.next();
            }
            raw_pos = valid_end;
            dec_pos += chunk.valid().len();
            if !chunk.invalid().is_empty() {
                let bad_end = raw_pos + chunk.invalid().len();
                while let Some(pair) = keys.peek_mut() {
                    let at = *pair.0;
                    if at > bad_end {
                        break;
                    }
                    *pair.1 = if at == bad_end { dec_pos + 3 } else { dec_pos };
                    keys.next();
                }
                raw_pos = bad_end;
                dec_pos += 3;
            }
        }
        for (_, landed) in keys {
            *landed = dec_pos;
        }
        return out;
    }
    let (mut from, mut grown) = (0, 0);
    for (at, landed) in out.iter_mut() {
        let at = (*at).min(stored.len());
        for &b in &stored[from..at] {
            if b >= 0x80 {
                grown += win1252_extra(b);
            }
        }
        from = at;
        *landed = at + grown;
    }
    out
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

/// The picture that an SVG holds. A cover page often has its picture in one.
fn in_svg(svg: &str) -> Option<String> {
    html::blocks(svg).blocks.iter().find_map(|block| record(block.image.as_deref()?))
}

pub fn image(file: &Path, name: &str) -> Option<Vec<u8>> {
    let number: usize = name.strip_prefix("recindex:")?.parse().ok()?;
    let bytes = std::fs::read(file).ok()?;
    let file = File::parse(&bytes).ok()?;
    Some(file.record(file.first_image.checked_add(number.checked_sub(1)?)?)?.to_vec())
}

/// The byte ranges of the book's parts: a KF8 file strings whole XHTML documents together,
/// an older one marks page breaks.
fn parts(text: &str, kf8: bool) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let needle: &[u8] = if kf8 { b"<html" } else { b"<mbp:pagebreak" };
    let mut cuts = vec![0];
    let mut pos = 0;
    while pos + needle.len() <= bytes.len() {
        let Some(rel) = html::find_ascii_ci(&bytes[pos..], needle) else { break };
        let at = pos + rel;
        let after = bytes.get(at + needle.len()).copied();
        let delim = after.is_none_or(|b| b == b'>' || b == b'/' || b.is_ascii_whitespace());
        if delim && at > 0 {
            cuts.push(at);
        }
        pos = at + needle.len();
    }
    cuts.push(text.len());
    cuts.windows(2).map(|w| (w[0], w[1])).collect()
}

/// A Mobipocket table of contents is a page of links, each to a byte position in the text.
/// The guide says where that page is.
fn toc_filepos(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let needle = b"<reference";
    let mut pos = 0;
    while pos + needle.len() <= bytes.len() {
        let Some(rel) = html::find_ascii_ci(&bytes[pos..], needle) else { return None };
        let at = pos + rel;
        let after = bytes.get(at + needle.len()).copied();
        if after.is_none_or(|b| b == b'>' || b == b'/' || b.is_ascii_whitespace()) {
            let end = html::tag_end(&bytes[at..]);
            if let Some(Token::Tag(tag)) = html::tokens(&text[at..at + end]).next()
                && tag.attr("type").as_deref() == Some("toc")
            {
                return tag.attr("filepos").and_then(|p| p.trim().parse::<usize>().ok());
            }
            pos = at + end;
        } else {
            pos = at + needle.len();
        }
    }
    None
}

#[cfg(test)]
fn toc_links(text: &str) -> Vec<(String, usize)> {
    toc_filepos(text).map_or_else(Vec::new, |at| toc_links_at(text, at))
}

fn toc_links_at(text: &str, mut toc_at: usize) -> Vec<(String, usize)> {
    if toc_at >= text.len() {
        return Vec::new();
    }
    let filepos = |tag: &html::Tag| tag.attr("filepos").and_then(|p| p.trim().parse::<usize>().ok());
    while !text.is_char_boundary(toc_at) {
        toc_at += 1;
    }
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
            Token::Tag(tag) if tag.name == "br" || html::is_block(&tag.name) => {
                if let Some((_, title)) = &mut link {
                    title.push(' ');
                }
            }
            Token::Text(raw) | Token::Literal(raw) => {
                if let Some((_, title)) = &mut link {
                    title.push_str(&html::decoded(raw));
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

    fn mobi(records: &[&[u8]], trailers: u16, codepage: u32) -> Vec<u8> {
        mobi_about(records, trailers, codepage, b"Title", &[])
    }

    fn mobi_about(records: &[&[u8]], trailers: u16, codepage: u32, name: &[u8], exth: &[(u32, &[u8])]) -> Vec<u8> {
        let mut head = vec![0u8; 16 + 264];
        head[0..2].copy_from_slice(&1u16.to_be_bytes());
        head[8..10].copy_from_slice(&(records.len() as u16).to_be_bytes());
        head[16..20].copy_from_slice(b"MOBI");
        head[20..24].copy_from_slice(&264u32.to_be_bytes());
        head[28..32].copy_from_slice(&codepage.to_be_bytes());
        head[88..92].copy_from_slice(&(name.len() as u32).to_be_bytes());
        head[108..112].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
        head[0xF2..0xF4].copy_from_slice(&trailers.to_be_bytes());
        if !exth.is_empty() {
            head[128..132].copy_from_slice(&0x40u32.to_be_bytes());
            head.extend([b"EXTH".as_slice(), &[0; 4], &(exth.len() as u32).to_be_bytes()].concat());
            for (kind, value) in exth {
                head.extend([&kind.to_be_bytes(), &(value.len() as u32 + 8).to_be_bytes(), *value].concat());
            }
        }
        let name_at = head.len() as u32;
        head[84..88].copy_from_slice(&name_at.to_be_bytes());
        head.extend(name);
        let all: Vec<&[u8]> = std::iter::once(head.as_slice()).chain(records.iter().copied()).collect();
        let mut out = vec![0u8; 78 + 8 * all.len()];
        out[60..68].copy_from_slice(b"BOOKMOBI");
        out[76..78].copy_from_slice(&(all.len() as u16).to_be_bytes());
        for (i, record) in all.iter().enumerate() {
            let at = out.len() as u32;
            out[78 + 8 * i..82 + 8 * i].copy_from_slice(&at.to_be_bytes());
            out.extend(*record);
        }
        out
    }

    #[test]
    fn reads_records_and_drops_their_trailing_bytes() {
        // Flag 2 puts one entry at the end of each record: here two junk bytes and its length, 3.
        let book = read(mobi(&[b"<p>One</p><mbp:pagebreak/><p>T\xAA\xAA\x83", b"wo</p>\xAA\xAA\x83"], 2, 65001)).unwrap();
        assert_eq!(book.meta.title, "Title");
        let texts: Vec<_> = book.chapters.iter().map(|c| c.blocks[0].text.as_str()).collect();
        assert_eq!(texts, ["One", "Two"]);
    }

    #[test]
    fn links_follow_byte_positions_in_windows_1252_text() {
        let (before, after) = (b"<p>caf\xE9 \x97 <a filepos=".as_slice(), b">go</a></p>".as_slice());
        let target = before.len() + 10 + after.len();
        let body = [before, format!("{target:010}").as_bytes(), after, b"<p>there</p>"].concat();
        let book = read(mobi(&[&body], 0, 1252)).unwrap();
        assert_eq!(book.chapters[0].blocks[0].text, "café — go");
        assert_eq!(book.chapters[0].blocks[0].links[0].to, Some((0, 1)));
    }

    #[test]
    fn a_link_opens_the_block_that_its_place_stands_in() {
        let body = "<p><a filepos=0000000000>go</a></p><p>zero</p><h2><a name=\"c\"></a>Chapter</h2>It was dark.<div align=\"center\"><p>para</p>more</div><p><img recindex=\"1\"/>under it</p><mbp:pagebreak/><blockquote><p>part</p></blockquote>";
        for (target, place) in [("<h2", (0, 2)), ("<a name", (0, 2)), ("It was", (0, 3)), ("<div", (0, 4)), ("<p>para", (0, 4)), ("more", (0, 5)), ("<p><img", (0, 6)), ("<img", (0, 6)), ("under", (0, 7)), ("<mbp", (1, 0)), ("<blockquote", (1, 0)), ("part", (1, 0))] {
            let at = format!("filepos={:010}", body.find(target).unwrap());
            let book = read(mobi(&[body.replacen("filepos=0000000000", &at, 1).as_bytes()], 0, 65001)).unwrap();
            assert_eq!(book.chapters[0].blocks[0].links[0].to, Some(place), "{target}");
        }
    }

    #[test]
    fn an_old_book_indents_unless_its_paragraphs_say_no() {
        let flat = "<p height=\"1em\" width=\"0pt\">A paragraph of text.</p>";
        for (body, indented) in [(flat.to_string(), false), (format!("{flat}<p>One.</p>"), false), ("<p>A paragraph of text.</p>".into(), true), ("<p width=\"0pt\">Title</p><div>A paragraph of text.</div>".into(), true), ("<p width=\"1em\">One.</p>".into(), true)] {
            assert_eq!(read(mobi(&[body.as_bytes()], 0, 65001)).unwrap().indented, indented, "{body}");
        }
    }

    #[test]
    fn unpacks_palmdoc_compression() {
        let mut out = Vec::new();
        // "abc", then a copy of 3 bytes from 3 back, a space joined to "d", and two literals.
        unpack(&[b'a', b'b', b'c', 0x80, 0x18, 0xE4, 2, 0xC3, 0xA9], &mut out);
        assert_eq!(out, b"abcabc d\xC3\xA9");
    }

    #[test]
    fn splits_old_files_at_page_breaks_and_kf8_at_documents() {
        let old = "<html><body><p>one</p><mbp:pagebreak/><p>two</p></body></html>";
        assert_eq!(parts(old, false).len(), 2);
        let kf8 = "<?xml?><html><body></body></html><p>one</p><html><body></body></html><p>two</p>";
        let cut: Vec<_> = parts(kf8, true).into_iter().map(|(a, b)| &kf8[a..b]).collect();
        assert_eq!(cut, ["<?xml?>", "<html><body></body></html><p>one</p>", "<html><body></body></html><p>two</p>"]);
    }

    #[test]
    fn a_kf8_page_gets_only_the_style_sheets_it_links() {
        let page = |sheets: &str| format!("<html><head>{sheets}</head><body></body></html><p class='x'>One</p><p class='y'>Two</p>");
        let link = |number: usize| format!("<link href='kindle:flow:000{number}?mime=text/css' rel='stylesheet' type='text/css'/>");
        let text = [page(&link(1)), page(&link(2)), page(&link(3)), page("")].concat();
        let flows = [text.as_str(), ".x { font-style: italic }", ".x { text-align: center } .y { display: none }", "@import url(kindle:flow:0001?mime=text/css); .x { text-align: center }"];
        let book = read(kf8(&flows, &[])).unwrap();
        let looks: Vec<_> = book.chapters.iter().map(|c| (c.blocks.len(), !c.blocks[0].marks.is_empty(), c.blocks[0].align == html::Align::Center)).collect();
        assert_eq!(looks, [(2, true, false), (1, false, true), (2, true, true), (2, false, false)]);
    }

    #[test]
    fn a_kf8_book_gets_the_rules_for_its_kind() {
        let link = |media: &str| format!("<link href='kindle:flow:0001?mime=text/css' rel='stylesheet' media='{media}'/>");
        let page = |media: &str| format!("<html><head>{}</head><body><p class='new'>New</p><p class='old'>Old</p></body></html>", link(media));
        let text = [page(""), page("amzn-kf8"), page("amzn-mobi")].concat();
        let book = read(kf8(&[&text, "@media amzn-kf8 { .old { display: none } } @media amzn-mobi { .new { display: none } }"], &[])).unwrap();
        let texts: Vec<Vec<&str>> = book.chapters.iter().map(|c| c.blocks.iter().map(|b| b.text.as_str()).collect()).collect();
        assert_eq!(texts, [vec!["New"], vec!["New"], vec!["New", "Old"]]);
    }
    #[test]
    fn picture_sources_name_a_record() {
        assert_eq!(record("recindex:00012").as_deref(), Some("recindex:12"));
        assert_eq!(record("kindle:embed:000C?mime=image/jpg").as_deref(), Some("recindex:12"));
        assert_eq!(record("images/cover.jpg"), None);
    }

    #[test]
    fn a_kf8_page_shows_the_picture_inside_its_svg() {
        let page = |number: usize| format!("<html><body><p><img src=\"kindle:flow:000{number}?mime=image/svg+xml\"/></p></body></html>");
        let text: String = (1..=4).map(page).collect();
        let around = "<svg xmlns:xlink=\"http://www.w3.org/1999/xlink\"><image width=\"800\" xlink:href=\"kindle:embed:000C?mime=image/jpeg\"/></svg>";
        let book = read(kf8(&[&text, around, "<svg><path d=\"M0 0h9\"/></svg>", "<svg><image href=\"kindle:flow:0001?mime=image/svg+xml\"/></svg>"], &[])).unwrap();
        let shown: Vec<_> = book.chapters.iter().map(|c| c.blocks[0].image.as_deref()).collect();
        assert_eq!(shown, [Some("recindex:12"), None, None, None]);
    }

    #[test]
    fn reads_the_contents_page_the_guide_points_to() {
        let body = "<p>one</p><mbp:pagebreak/><p><a filepos=0000000009>Chapter <i>One</i></a></p><p><a filepos=15>Two<br/>Three</a></p><mbp:pagebreak/>";
        let at = 80 + body.find("<p><a").unwrap();
        let guide = format!("{:<80}", format!("<guide><reference type=\"toc\" filepos={at:010} /></guide>"));
        let text = format!("{guide}{body}<p>after</p>");
        assert_eq!(toc_links(&text), [("Chapter One".to_string(), 9), ("Two Three".to_string(), 15)]);
    }

    #[test]
    fn windows_1252_byte_growth_matches_the_decoder() {
        for b in 0u8..=255 {
            let raw = [b];
            let decoded = encoding_rs::WINDOWS_1252.decode_without_bom_handling(&raw).0;
            let extra = if b >= 0x80 { win1252_extra(b) } else { 0 };
            assert_eq!(1 + extra, decoded.len(), "byte 0x{b:02x}");
        }
    }

    #[test]
    fn toc_and_links_track_shifted_win1252_bom_and_lossy_utf8_offsets() {
        let mut body = b"<guide><reference type=\"toc\" filepos=0000000000 /></guide>".to_vec();
        let first_block = body.len();
        body.extend_from_slice(b"<p>");
        body.extend_from_slice(&[0x97u8; 40]);
        body.extend_from_slice(format!("<a filepos={first_block:010}>NotTOC</a></p><mbp:pagebreak/>").as_bytes());
        let toc_at = body.len();
        body.extend_from_slice(format!("<p><a filepos={first_block:010}>Real TOC</a></p><mbp:pagebreak/><p>End</p>").as_bytes());
        body[37..47].copy_from_slice(format!("{toc_at:010}").as_bytes());
        let book = read(mobi(&[&body], 0, 1252)).unwrap();
        assert_eq!(book.toc.len(), 1);
        assert_eq!(book.toc[0].title, "Real TOC");

        let prefix = b"\xEF\xBB\xBF<p><a filepos=";
        let mid = b">go</a><p>a<p>b</p>";
        let target = prefix.len() + 10 + b">go</a>".len();
        let mut bom = prefix.to_vec();
        bom.extend_from_slice(format!("{target:010}").as_bytes());
        bom.extend_from_slice(mid);
        let bom_book = read(mobi(&[&bom], 0, 1252)).unwrap();
        // `\xEF\xBB\xBF` is literal Win-1252 text (`ï»¿`) as block 0; the link is block 1 pointing to block 2 (`a`).
        assert_eq!(bom_book.chapters[0].blocks[1].links[0].to, Some((0, 2)));

        let bad_prefix = b"<p>\xFF\xFF\xFF<a filepos=";
        let bad_target = bad_prefix.len() + 10 + b">go</a>".len();
        let mut lossy = bad_prefix.to_vec();
        lossy.extend_from_slice(format!("{bad_target:010}").as_bytes());
        lossy.extend_from_slice(mid);
        let lossy_book = read(mobi(&[&lossy], 0, 65001)).unwrap();
        assert_eq!(lossy_book.chapters[0].blocks[0].links[0].to, Some((0, 1)));
    }

    #[test]
    fn the_names_of_a_windows_1252_book_keep_their_accents() {
        let read = |codepage: u32, name: &[u8], author: &[u8], about: &[u8]| {
            let meta = read(mobi_about(&[b"<p>One</p>"], 0, codepage, name, &[(EXTH_AUTHOR, author), (EXTH_DESCRIPTION, about), (EXTH_SUBJECT, author)])).unwrap().meta;
            (meta.title, meta.author.clone(), meta.description, meta.tags == [meta.author])
        };
        let expected = ("Les Misérables".to_string(), "Charlotte Brontë".to_string(), "“Reader” — I".to_string(), true);
        assert_eq!(read(1252, b"Les Mis\xE9rables", b"Charlotte Bront\xEB", b"<p>\x93Reader\x94 \x97 I</p>"), expected);
        for codepage in [1252, 65001] {
            assert_eq!(read(codepage, "Les Misérables".as_bytes(), "Charlotte Brontë".as_bytes(), "<p>“Reader” — I</p>".as_bytes()), expected, "{codepage}");
        }
    }

    #[test]
    fn a_file_with_an_old_and_a_kf8_copy_is_read_as_the_old_one() {
        let guide = |at: usize| format!("<guide><reference type=\"toc\" filepos={at:010} /></guide>");
        let body = |at: usize| format!("{}<p><a filepos={at:010}>Two</a></p><mbp:pagebreak/>", guide(guide(0).len()));
        let text = format!("{}<p>There</p>", body(body(0).len()));
        let table = [b"FDST".as_slice(), &12u32.to_be_bytes(), &1u32.to_be_bytes(), &0u32.to_be_bytes(), &80u32.to_be_bytes()].concat();
        let mut file = mobi(&[text.as_bytes(), b"BOUNDARY", &table], 0, 65001);
        // The second copy is not in the text records of the first.
        let head = u32::from_be_bytes(file[78..82].try_into().unwrap()) as usize;
        file[head + 9] = 1;
        file[head + 39] = 6;
        let book = read(file).unwrap();
        assert_eq!(book.chapters.iter().map(|c| c.blocks[0].text.as_str()).collect::<Vec<_>>(), ["Two", "There"]);
        assert_eq!(book.chapters[0].blocks[0].links[0].to, Some((1, 0)));
        assert_eq!((book.toc.len(), book.toc[0].chapter), (1, 1));
    }

    /// A KF8 file: its text and style sheets, the table of where each is, and other records after that.
    fn kf8(flows: &[&str], records: &[Vec<u8>]) -> Vec<u8> {
        let mut table = [b"FDST".as_slice(), &12u32.to_be_bytes(), &(flows.len() as u32).to_be_bytes()].concat();
        let mut at = 0;
        for flow in flows {
            table.extend((at as u32).to_be_bytes());
            at += flow.len();
            table.extend((at as u32).to_be_bytes());
        }
        let text = flows.concat();
        let all: Vec<&[u8]> = [text.as_bytes(), &table].into_iter().chain(records.iter().map(Vec::as_slice)).collect();
        let mut file = mobi(&all, 0, 65001);
        let head = u32::from_be_bytes(file[78..82].try_into().unwrap()) as usize;
        // Only the first record is text.
        file[head + 8..head + 10].copy_from_slice(&1u16.to_be_bytes());
        file[head + 39] = 8;
        if !records.is_empty() {
            file[head + 248..head + 256].copy_from_slice(&[0, 0, 0, 5, 0, 0, 0, 3]);
        }
        file
    }

    /// The two records of an index with one control byte: its tags, and then its entries.
    fn index(tags: &[[u8; 4]], entries: &[(String, u8, Vec<usize>)]) -> [Vec<u8>; 2] {
        let head = |start: usize, count: usize| {
            let mut head = [b"INDX".as_slice(), &[0; 188]].concat();
            head[4..8].copy_from_slice(&192u32.to_be_bytes());
            head[20..24].copy_from_slice(&(start as u32).to_be_bytes());
            head[24..28].copy_from_slice(&(count as u32).to_be_bytes());
            head
        };
        let tags = [tags.concat(), vec![0, 0, 0, 1]].concat();
        let first = [head(0, 1), b"TAGX".to_vec(), (12 + tags.len() as u32).to_be_bytes().to_vec(), 1u32.to_be_bytes().to_vec(), tags].concat();
        let (mut body, mut table) = (Vec::new(), b"IDXT".to_vec());
        for (name, control, numbers) in entries {
            table.extend((192 + body.len() as u16).to_be_bytes());
            body.push(name.len() as u8);
            body.extend(name.bytes());
            body.push(*control);
            for number in numbers {
                body.extend([(number >> 14 & 0x7F) as u8, (number >> 7 & 0x7F) as u8, (number & 0x7F) as u8 | 0x80]);
            }
        }
        [first, [head(192 + body.len(), entries.len()), body, table].concat()]
    }

    #[test]
    fn the_fragments_of_a_kf8_page_go_inside_its_outer_tags() {
        // Each page is its outer tags with "|" at the places of the fragments, and then the fragments.
        let read_pages = |pages: &[(&str, &[&str])], shift: usize| {
            let (mut stored, mut whole, mut skeletons, mut fragments) = (String::new(), String::new(), Vec::new(), Vec::new());
            for (outer, parts) in pages {
                let (start, length, count) = (stored.len(), outer.replace('|', "").len(), parts.len());
                skeletons.push((format!("SKEL{:010}", skeletons.len()), 0b1010, vec![count, count, start, length, start, length]));
                stored += &outer.replace('|', "");
                let mut outer = outer.split('|');
                whole += outer.next().unwrap();
                for (part, after) in parts.iter().zip(outer) {
                    fragments.push((format!("{:010}", whole.len() + shift), 0b1111, vec![0, skeletons.len() - 1, fragments.len(), 0, part.len()]));
                    stored += part;
                    whole += part;
                    whole += after;
                }
            }
            let tables = [index(&[[1, 1, 3, 0], [6, 2, 12, 0]], &skeletons), index(&[[2, 1, 1, 0], [3, 1, 2, 0], [4, 1, 4, 0], [6, 2, 8, 0]], &fragments)].concat();
            let looks = |flows: &str, tables: &[Vec<u8>]| read(kf8(&[flows], tables)).unwrap().chapters.into_iter().map(|c| format!("{:?}", c.blocks)).collect::<Vec<_>>();
            (looks(&stored, &tables), looks(&whole, &[]), looks(&stored, &[]))
        };
        let pages: [(&str, &[&str]); 4] = [
            ("<html><head><title>é</title></head><body><blockquote>|</blockquote></body></html>", &["<p>Said.</p><p>Said again.</p>"]),
            ("<html><body><h1>|</h1><ol>|</ol></body></html>", &["Steps", "<li>First</li><li>Second</li>"]),
            ("<html><body><p>No fragments.</p></body></html>", &[]),
            ("<html><body><div style=\"font-style: italic; text-align: center\">||</div></body></html>", &["<p>One</p>", "<p>Two</p>"]),
        ];
        let (joined, whole, apart) = read_pages(&pages, 0);
        assert_eq!(joined, whole);
        assert_ne!(joined, apart);
        // A table that points into a tag or past the page does not change the text.
        for shift in [1, 9000] {
            let (joined, _, apart) = read_pages(&pages, shift);
            assert_eq!(joined, apart, "{shift}");
        }
    }

    #[test]
    fn a_position_with_no_text_before_the_next_block_opens_that_block() {
        let opens = |body: &str| {
            let (before, after) = body.split_once('|').unwrap();
            let link = |at: usize| format!("<guide><reference type=\"toc\" filepos={:010} /></guide><p><a filepos={at:010}>Go</a></p><mbp:pagebreak/>", 58);
            let text = format!("{}{before}{after}", link(link(0).len() + before.len()));
            assert_eq!(text.find("<p>"), Some(58));
            let book = read(mobi(&[text.as_bytes()], 0, 65001)).unwrap();
            let opened = |(chapter, block): (usize, usize)| book.chapters[chapter].blocks[block].text.clone();
            let linked = book.chapters[0].blocks[0].links[0].to.map(opened);
            assert_eq!(book.toc.first().map(|entry| opened((entry.chapter, entry.block))), linked);
            linked.unwrap_or_default()
        };
        let end = "<p>The end.</p><mbp:pagebreak/>";
        for wrapped in ["<h1>Two</h1>", "<div><h1>Two</h1></div>", "<a ></a> <h1>Two</h1>", "<blockquote><p>Two</p></blockquote>", "<mbp:pagebreak/><p>&nbsp;</p><h1>Two</h1>", "<p><img recindex=\"1\" alt=\"Two\"/></p>"] {
            assert_eq!(opens(&format!("{end}|{wrapped}")), "Two", "{wrapped}");
        }
        assert_eq!(opens("<p>The end.</p><p>|<a></a></p><mbp:pagebreak/><h1>Two</h1>"), "Two");
        assert_eq!(opens("<p>The end.</p>|<mbp:pagebreak/><h1>Two</h1>"), "Two");
        assert_eq!(opens("<p>The |end.</p><h1>Two</h1>"), "The end.");
        assert_eq!(opens("<p>The end.|<a></a></p><mbp:pagebreak/><h1>Two</h1>"), "The end.");
        assert_eq!(opens("<p>The <i>end.</i>|</p><h1>Two</h1>"), "The end.");
        assert_eq!(opens("|<img recindex=\"1\" alt=\"One\"/><h1>Two</h1>"), "One");
        assert_eq!(opens("<h1>Two</h1><p>The end.</p>|<p></p>"), "The end.");
    }

    #[test]
    fn a_position_before_the_first_block_opens_that_block() {
        let body = "<html><body><div><p><a filepos=0000000006>Go</a></p></div></body></html>";
        assert_eq!(read(mobi(&[body.as_bytes()], 0, 65001)).unwrap().chapters[0].blocks[0].links[0].to, Some((0, 0)));
    }

    #[test]
    fn the_year_and_the_language_come_from_the_header() {
        let about = |exth: &[(u32, &[u8])], locale: u8| {
            let mut file = mobi_about(&[b"<p>One</p>"], 0, 65001, b"Title", exth);
            let head = u32::from_be_bytes(file[78..82].try_into().unwrap()) as usize;
            file[head + 94..head + 96].copy_from_slice(&[4, locale]);
            read(file).unwrap().meta
        };
        for date in ["2010-03-15T00:00:00+00:00", "15 March 2010", "03/15/2010", "March 2010"] {
            assert_eq!(about(&[(EXTH_DATE, date.as_bytes())], 0).published, "2010", "{date}");
        }
        assert_eq!(about(&[(EXTH_LANGUAGE, b"fr")], 9).language, "fr");
        assert_eq!([0, 9, 12].map(|locale| about(&[(EXTH_LANGUAGE, b"")], locale).language), ["", "en", "und"]);
    }
}
