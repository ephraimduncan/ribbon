pub mod epub;
pub mod fb2;
pub mod html;
pub mod mobi;
mod sheets;

pub use html::{Block, Kind, Mark};
use crate::hash::FastMap;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const EXTENSIONS: [&str; 4] = ["epub", "mobi", "azw3", "fb2"];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Meta {
    pub title: String,
    pub author: String,
    pub series: String,
    pub series_index: f64,
    pub description: String,
    pub published: String,
    pub translator: String,
    pub language: String,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Chapter {
    pub title: String,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TocEntry {
    pub title: String,
    pub chapter: usize,
    pub block: usize,
    pub depth: usize,
}

/// The place of a block, given the number of blocks in each chapter. One past the end of a chapter is the start of the next.
fn place_of(lengths: &[usize], chapter: usize, block: usize) -> Option<(usize, usize)> {
    let length = *lengths.get(chapter)?;
    Some(match block {
        block if block < length => (chapter, block),
        _ if chapter + 1 < lengths.len() => (chapter + 1, 0),
        _ => (chapter, length.checked_sub(1)?),
    })
}

#[derive(Clone, Debug, Default)]
pub struct Book {
    pub meta: Meta,
    pub chapters: Vec<Chapter>,
    pub toc: Vec<TocEntry>,
    pub cover: Option<Vec<u8>>,
    pub fonts: Vec<Vec<u8>>,
    pub file: PathBuf,
    pub images: Arc<ImageStore>,
    pub indented: bool,
}

#[derive(Default)]
pub struct ImageStore {
    inner: Mutex<ImageSource>,
}

impl std::fmt::Debug for ImageStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ImageStore")
    }
}

#[derive(Default)]
enum ImageSource {
    #[default]
    None,
    Epub { path: PathBuf, archive: Option<zip::ZipArchive<std::fs::File>> },
    Mobi { path: PathBuf, file: Option<std::fs::File>, first_image: usize, starts: Vec<u64>, len: u64 },
    Fb2 { path: PathBuf, file: Option<std::fs::File>, offsets: FastMap<String, (u64, usize)> },
}

impl ImageStore {
    pub(crate) fn epub(path: PathBuf) -> Arc<ImageStore> {
        Arc::new(ImageStore { inner: Mutex::new(ImageSource::Epub { path, archive: None }) })
    }

    pub(crate) fn mobi(first_image: usize, starts: Vec<u64>, len: u64) -> Arc<ImageStore> {
        Arc::new(ImageStore { inner: Mutex::new(ImageSource::Mobi { path: PathBuf::new(), file: None, first_image, starts, len }) })
    }

    pub(crate) fn fb2(offsets: FastMap<String, (u64, usize)>) -> Arc<ImageStore> {
        Arc::new(ImageStore { inner: Mutex::new(ImageSource::Fb2 { path: PathBuf::new(), file: None, offsets }) })
    }

    fn bind(&self, path: &Path) {
        if let Ok(mut guard) = self.inner.lock() {
            match &mut *guard {
                ImageSource::Epub { path: p, .. }
                | ImageSource::Mobi { path: p, .. }
                | ImageSource::Fb2 { path: p, .. } => *p = path.to_path_buf(),
                ImageSource::None => {}
            }
        }
    }

    pub fn read(&self, fallback_file: &Path, name: &str) -> Option<Vec<u8>> {
        if name.starts_with("data:") {
            return inline_picture(name);
        }
        let mut guard = self.inner.lock().ok()?;
        match &mut *guard {
            ImageSource::Epub { path, archive } => {
                if archive.is_none() {
                    let target = if path.as_os_str().is_empty() { fallback_file } else { path.as_path() };
                    *archive = zip::ZipArchive::new(std::fs::File::open(target).ok()?).ok();
                }
                let zip = archive.as_mut()?;
                let mut entry = zip.by_name(name).ok()?;
                let mut out = Vec::with_capacity(entry.size().min(epub::MAX_PREALLOC as u64) as usize);
                entry.read_to_end(&mut out).ok()?;
                Some(out)
            }
            ImageSource::Mobi { path, file, first_image, starts, len } => {
                let number: usize = name.strip_prefix("recindex:")?.parse().ok()?;
                let record = first_image.checked_add(number.checked_sub(1)?)?;
                let start = *starts.get(record)?;
                let end = starts.get(record + 1).copied().unwrap_or(*len);
                if end < start {
                    return None;
                }
                if file.is_none() {
                    let target = if path.as_os_str().is_empty() { fallback_file } else { path.as_path() };
                    *file = std::fs::File::open(target).ok();
                }
                let f = file.as_mut()?;
                f.seek(SeekFrom::Start(start)).ok()?;
                let mut out = vec![0u8; (end - start) as usize];
                f.read_exact(&mut out).ok()?;
                Some(out)
            }
            ImageSource::Fb2 { path, file, offsets } => {
                let &(start, size) = offsets.get(name.strip_prefix('#')?)?;
                if file.is_none() {
                    let target = if path.as_os_str().is_empty() { fallback_file } else { path.as_path() };
                    *file = std::fs::File::open(target).ok();
                }
                let f = file.as_mut()?;
                f.seek(SeekFrom::Start(start)).ok()?;
                let mut raw = vec![0u8; size];
                f.read_exact(&mut raw).ok()?;
                fb2::decode_base64(&raw)
            }
            ImageSource::None => image(fallback_file, name),
        }
    }

    pub fn read_dimensions(&self, fallback_file: &Path, name: &str) -> Option<(f32, f32)> {
        if name.starts_with("data:") {
            return dimensions_from_bytes(&inline_picture(name)?);
        }
        let mut guard = self.inner.lock().ok()?;
        match &mut *guard {
            ImageSource::Epub { path, archive } => {
                if archive.is_none() {
                    let target = if path.as_os_str().is_empty() { fallback_file } else { path.as_path() };
                    *archive = zip::ZipArchive::new(std::fs::File::open(target).ok()?).ok();
                }
                let zip = archive.as_mut()?;
                let mut entry = zip.by_name(name).ok()?;
                let hint = entry.size().min(epub::MAX_PREALLOC as u64) as usize;
                dimensions_from_reader(&mut entry, hint)
            }
            ImageSource::Mobi { path, file, first_image, starts, len } => {
                let number: usize = name.strip_prefix("recindex:")?.parse().ok()?;
                let record = first_image.checked_add(number.checked_sub(1)?)?;
                let start = *starts.get(record)?;
                let end = starts.get(record + 1).copied().unwrap_or(*len);
                if end < start {
                    return None;
                }
                if file.is_none() {
                    let target = if path.as_os_str().is_empty() { fallback_file } else { path.as_path() };
                    *file = std::fs::File::open(target).ok();
                }
                let f = file.as_mut()?;
                f.seek(SeekFrom::Start(start)).ok()?;
                let mut limited = f.take(end - start);
                dimensions_from_reader(&mut limited, (end - start) as usize)
            }
            ImageSource::Fb2 { path, file, offsets } => {
                let &(start, size) = offsets.get(name.strip_prefix('#')?)?;
                if file.is_none() {
                    let target = if path.as_os_str().is_empty() { fallback_file } else { path.as_path() };
                    *file = std::fs::File::open(target).ok();
                }
                let f = file.as_mut()?;
                for cap in [5600usize, 88 * 1024, size] {
                    let take = cap.min(size);
                    f.seek(SeekFrom::Start(start)).ok()?;
                    let mut raw = vec![0u8; take];
                    f.read_exact(&mut raw).ok()?;
                    raw.retain(|b| *b > b' ');
                    if take < size {
                        raw.truncate(raw.len() & !3);
                    }
                    if let Some(decoded) = fb2::decode_base64(&raw)
                        && let Some(dims) = dimensions_from_bytes(&decoded)
                    {
                        return Some(dims);
                    }
                    if take >= size {
                        break;
                    }
                }
                None
            }
            ImageSource::None => dimensions_from_bytes(&image(fallback_file, name)?),
        }
    }
}

/// The picture in a `data:` address, which holds the bytes and not a file name.
fn inline_picture(name: &str) -> Option<Vec<u8>> {
    let (kind, data) = name.strip_prefix("data:")?.split_once(',')?;
    kind.ends_with(";base64").then(|| fb2::decode_base64(epub::percent_decode(data).as_bytes()))?
}

fn fast_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
        let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
        return (w > 0 && h > 0).then_some((w, h));
    }
    if bytes.len() >= 10 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        let w = u16::from_le_bytes(bytes[6..8].try_into().ok()?) as u32;
        let h = u16::from_le_bytes(bytes[8..10].try_into().ok()?) as u32;
        return (w > 0 && h > 0).then_some((w, h));
    }
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2usize;
        while i + 1 < bytes.len() {
            if bytes[i] != 0xFF {
                return None;
            }
            while i < bytes.len() && bytes[i] == 0xFF {
                i += 1;
            }
            if i >= bytes.len() {
                return None;
            }
            let marker = bytes[i];
            i += 1;
            if marker == 0xD9 || marker == 0xDA {
                return None;
            }
            if matches!(marker, 0x01 | 0xD0..=0xD8) {
                continue;
            }
            if i + 2 > bytes.len() {
                return None;
            }
            let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
            if seg_len < 2 {
                return None;
            }
            if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
                if i + 7 > bytes.len() {
                    return None;
                }
                let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                return (w > 0 && h > 0).then_some((w, h));
            }
            i += seg_len;
        }
    }
    None
}

fn dimensions_from_bytes(bytes: &[u8]) -> Option<(f32, f32)> {
    if let Some((w, h)) = fast_image_dimensions(bytes) {
        return Some((w as f32, h as f32));
    }
    let (w, h) = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?.into_dimensions().ok()?;
    (w > 0 && h > 0).then_some((w as f32, h as f32))
}

fn dimensions_from_reader<R: Read>(reader: &mut R, hint: usize) -> Option<(f32, f32)> {
    const FIRST: usize = 1024;
    const SECOND: usize = 16 * 1024;
    let mut head = [0u8; FIRST];
    let mut n = 0;
    while n < FIRST {
        let got = reader.read(&mut head[n..]).ok()?;
        if got == 0 {
            break;
        }
        n += got;
    }
    if let Some(dims) = dimensions_from_bytes(&head[..n]) {
        return Some(dims);
    }
    if n < FIRST {
        return None;
    }
    let mut buf = Vec::with_capacity(hint.clamp(SECOND, epub::MAX_PREALLOC));
    buf.extend_from_slice(&head);
    buf.resize(SECOND, 0);
    let mut total = FIRST;
    while total < SECOND {
        let got = reader.read(&mut buf[total..]).ok()?;
        if got == 0 {
            break;
        }
        total += got;
    }
    buf.truncate(total);
    if let Some(dims) = dimensions_from_bytes(&buf) {
        return Some(dims);
    }
    if total < SECOND {
        return None;
    }
    reader.read_to_end(&mut buf).ok()?;
    dimensions_from_bytes(&buf)
}

/// The year in a date of any form. Calibre writes the year 101 for a book without a date, which a time zone can move to 100.
fn year(date: &str) -> String {
    let digits = date.split(|c: char| !c.is_ascii_digit()).find(|run| run.len() >= 4);
    digits.map(|run| &run[..4]).filter(|year| !matches!(*year, "0000" | "0100" | "0101")).unwrap_or_default().to_string()
}

pub fn label_of(heading: &str) -> (&str, &str) {
    match heading.split_once('\n') {
        Some((first, name)) if numbers_a_part(first) => (first, name),
        _ => ("", heading),
    }
}

pub fn numbers_a_part(line: &str) -> bool {
    const PARTS: [&str; 10] = ["chapter", "part", "book", "volume", "section", "act", "scene", "canto", "letter", "appendix"];
    const ALONE: [&str; 7] = ["prologue", "epilogue", "introduction", "preface", "foreword", "afterword", "interlude"];
    const SPELLED: [&str; 19] = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen"];
    const TENS: [&str; 8] = ["twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];
    let line = line.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    let number = |words: &[&str]| {
        let word = words.join("-");
        match word.split_once(['-', '\u{2010}', '\u{2011}']) {
            Some((ten, one)) => TENS.contains(&ten) && SPELLED[..9].contains(&one),
            None => word.parse::<u32>().is_ok() || roman(&word).is_some() || SPELLED.contains(&word.as_str()) || TENS.contains(&word.as_str()),
        }
    };
    match line.split_whitespace().collect::<Vec<_>>().as_slice() {
        [word] if ALONE.contains(word) => true,
        [part, words @ ..] if PARTS.contains(part) => number(words) || matches!(words, [word] if word.len() == 1),
        words => number(words),
    }
}

pub fn roman(word: &str) -> Option<u32> {
    const NUMERALS: [(&str, i32); 9] = [("C", 100), ("XC", 90), ("L", 50), ("XL", 40), ("X", 10), ("IX", 9), ("V", 5), ("IV", 4), ("I", 1)];
    let value = |c: char| match c.to_ascii_uppercase() {
        'I' => Some(1),
        'V' => Some(5),
        'X' => Some(10),
        'L' => Some(50),
        'C' => Some(100),
        _ => None,
    };
    let digits: Option<Vec<i32>> = word.chars().map(value).collect();
    let digits = digits?;
    let sum: i32 = digits.iter().enumerate().map(|(i, d)| if digits.get(i + 1).is_some_and(|next| next > d) { -d } else { *d }).sum();
    // Words such as "civil" have only these letters too, but not in the order of a numeral.
    let (mut left, mut numeral) = (sum, String::new());
    for (letters, value) in NUMERALS {
        while left >= value {
            numeral.push_str(letters);
            left -= value;
        }
    }
    let word = word.to_ascii_uppercase().replace("VIIII", "IX").replace("IIII", "IV").replace("LXXXX", "XC").replace("XXXX", "XL");
    ((1..500).contains(&sum) && numeral == word).then_some(sum as u32)
}

pub fn format_of(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    EXTENSIONS.into_iter().find(|e| *e == ext)
}

/// On some disks, macOS puts a `._` file with the attributes of a file beside it.
pub fn is_mac_shadow(name: &str) -> bool {
    name.starts_with("._")
}

pub fn open(path: &Path) -> Result<Book, String> {
    let format = format_of(path).ok_or("Ribbon opens EPUB, MOBI, AZW3 and FB2 files.")?;
    let bytes = std::fs::read(path).map_err(|e| format!("Could not read the file: {e}"))?;
    let mut book = match format {
        "epub" => epub::read(&bytes),
        "fb2" => fb2::read(&bytes),
        _ => mobi::read(bytes),
    }?;
    book.finish(path);
    if book.chapters.is_empty() {
        return Err("Ribbon found no text in this book.".into());
    }
    book.file = path.to_path_buf();
    if format == "epub" {
        book.images = ImageStore::epub(path.to_path_buf());
    } else {
        book.images.bind(path);
    }
    Ok(book)
}

/// Reads the parts of a book on all cores. A part that panics its reader gives None, so the others keep their places.
fn read_parts<'a, T: Sync, U: Send>(parts: &'a [T], read: impl Fn(&'a T) -> U + Sync) -> Vec<Option<U>> {
    let read = |part: &'a T| catch_unwind(AssertUnwindSafe(|| read(part))).ok();
    if parts.len() < 4 {
        return parts.iter().map(read).collect();
    }
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).min(parts.len()).min(8);
    std::thread::scope(|scope| {
        let workers: Vec<_> = parts.chunks(parts.len().div_ceil(threads)).map(|chunk| scope.spawn(|| chunk.iter().map(read).collect::<Vec<_>>())).collect();
        workers.into_iter().flat_map(|worker| worker.join().expect("a worker catches its panics")).collect()
    })
}

/// Stands in the place of a part that could not be read: places are stored by chapter number.
const UNREAD: &str = "<p><i>Ribbon could not read this part of the book.</i></p>";

fn unread() -> html::Parsed {
    html::blocks(UNREAD)
}

pub fn image(file: &Path, name: &str) -> Option<Vec<u8>> {
    match format_of(file)? {
        "epub" => epub::image(file, name),
        "fb2" => fb2::image(file, name),
        _ => mobi::image(file, name),
    }
}

impl Book {
    fn finish(&mut self, path: &Path) {
        self.chapters.retain(|c| !c.blocks.is_empty());
        if self.meta.title.trim().is_empty() {
            self.meta.title = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        }
        self.toc.retain(|t| t.chapter < self.chapters.len() && !t.title.is_empty());
        if self.toc.is_empty() {
            self.toc = self.headings();
        }
        for (i, chapter) in self.chapters.iter_mut().enumerate() {
            if chapter.title.is_empty() {
                chapter.title = self.toc.iter().filter(|t| t.chapter <= i).max_by_key(|t| (t.chapter, t.block)).map(|t| t.title.clone()).unwrap_or_default();
            }
        }
    }

    fn headings(&self) -> Vec<TocEntry> {
        let mut toc = Vec::new();
        for (chapter, c) in self.chapters.iter().enumerate() {
            let before = toc.len();
            for (block, b) in c.blocks.iter().enumerate() {
                if let Kind::Heading(level) = b.kind
                    && level <= 2
                {
                    let title = match label_of(&b.text) {
                        ("", name) => name.replace('\n', " "),
                        (label, name) => format!("{}: {}", label.trim_matches(|c: char| !c.is_alphanumeric()), name.replace('\n', " ")),
                    };
                    toc.push(TocEntry { title, chapter, block, depth: 0 });
                }
            }
            if toc.len() == before && !c.title.is_empty() {
                toc.push(TocEntry { title: c.title.clone(), chapter, block: 0, depth: 0 });
            }
        }
        let first_level = |entry: &TocEntry, after: usize| self.chapters[entry.chapter].blocks.get(entry.block + after).is_some_and(|b| b.kind == Kind::Heading(1));
        // A single first-level heading is the title of the book, not a part of it.
        if toc.iter().filter(|entry| first_level(entry, 0)).count() > 1 {
            let mut in_part = false;
            for entry in &mut toc {
                // A smaller heading just above a first-level one is its label: "Chapter 1" above "Loomings".
                let part = first_level(entry, 0) || first_level(entry, 1);
                entry.depth = (in_part && !part) as usize;
                in_part |= part;
            }
        }
        toc
    }

    pub fn words(&self) -> usize {
        self.chapters.iter().flat_map(|c| &c.blocks).map(Block::words).sum()
    }
}

impl Block {
    /// The words that the page shows. The text of a picture is its description, which does not show.
    pub fn words(&self) -> usize {
        if self.kind == Kind::Image { 0 } else { count_words(&self.text) }
    }
}

#[inline]
pub fn count_words(text: &str) -> usize {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut words = 0;
    let mut in_word = false;
    while i < len {
        let b = bytes[i];
        if b < 0x80 {
            let ws = b == b' ' || (b >= 0x09 && b <= 0x0D);
            if ws {
                in_word = false;
            } else if !in_word {
                words += 1;
                in_word = true;
            }
            i += 1;
        } else {
            let ch = text[i..].chars().next().unwrap();
            if ch.is_whitespace() {
                in_word = false;
            } else if !in_word {
                words += 1;
                in_word = true;
            }
            i += ch.len_utf8();
        }
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use image::{ImageFormat, RgbaImage};

    #[test]
    fn word_counter_matches_split_whitespace_on_ascii_and_unicode() {
        let samples = [
            "",
            "   \t\n\r\x0B  ",
            "Call me Ishmael.",
            "“Well,” said\u{00A0}Queequeg—quietly.\tThree\x0Bwords\u{3000}here",
            "日本語 テスト café naïve",
        ];
        for sample in samples {
            assert_eq!(count_words(sample), sample.split_whitespace().count(), "{sample:?}");
        }
    }

    #[test]
    fn header_dimension_reader_handles_png_gif_jpeg_and_webp() {
        let img = RgbaImage::from_pixel(37, 53, image::Rgba([120, 80, 40, 255]));
        for fmt in [ImageFormat::Png, ImageFormat::Gif, ImageFormat::Jpeg, ImageFormat::WebP] {
            let mut buf = Vec::new();
            let dyn_img = image::DynamicImage::ImageRgba8(img.clone());
            if fmt == ImageFormat::Jpeg {
                dyn_img.to_rgb8().write_to(&mut Cursor::new(&mut buf), fmt).unwrap();
            } else {
                dyn_img.write_to(&mut Cursor::new(&mut buf), fmt).unwrap();
            }
            let mut cursor = Cursor::new(buf.as_slice());
            assert_eq!(dimensions_from_reader(&mut cursor, buf.len()), Some((37.0, 53.0)), "{fmt:?}");
        }
        assert_eq!(dimensions_from_bytes(b"not an image"), None);
    }

    #[test]
    fn a_part_that_panics_leaves_a_gap_in_its_place() {
        for count in [3, 40] {
            let parts: Vec<usize> = (0..count).collect();
            let read = read_parts(&parts, |&part| if part == 1 { panic!("a broken part") } else { part });
            let expected: Vec<_> = parts.iter().map(|&part| (part != 1).then_some(part)).collect();
            assert_eq!(read, expected);
        }
    }

    #[test]
    fn a_picture_in_a_data_address_is_read_from_the_address() {
        let mut png = Vec::new();
        RgbaImage::new(3, 2).write_to(&mut Cursor::new(&mut png), ImageFormat::Png).unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(&png).replace('+', "%2B");
        let name = format!("data:image/png;base64,{}\n  {}", &data[..20], &data[20..]);
        let images = ImageStore::epub(PathBuf::new());
        assert_eq!(images.read(Path::new(""), &name), Some(png));
        assert_eq!(images.read_dimensions(Path::new(""), &name), Some((3.0, 2.0)));
        assert_eq!(images.read(Path::new(""), "data:image/svg+xml,<svg/>"), None);
    }

    #[test]
    fn a_heading_splits_at_the_line_that_numbers_it() {
        assert_eq!(label_of("Chapter 12\nBiographical"), ("Chapter 12", "Biographical"));
        assert_eq!(label_of("IV.\nThe Nellie"), ("IV.", "The Nellie"));
        assert_eq!(label_of("PART ONE\nThe Sea"), ("PART ONE", "The Sea"));
        assert_eq!(label_of("Prologue\nThe Boy"), ("Prologue", "The Boy"));
        assert_eq!(label_of("— ONE —\nThe Basics"), ("— ONE —", "The Basics"));
        assert_eq!(label_of("Ten Tales\nof Strategy"), ("", "Ten Tales\nof Strategy"));
        assert_eq!(label_of("10 Rules\nfor Life"), ("", "10 Rules\nfor Life"));
        assert_eq!(label_of("Avinash K. Dixit\nBarry J. Nalebuff"), ("", "Avinash K. Dixit\nBarry J. Nalebuff"));
        assert_eq!(label_of("Loomings"), ("", "Loomings"));
        for number in ["Chapter Twenty", "Chapter Twenty-One", "CHAPTER THIRTY TWO.", "Part Forty\u{2011}Three", "Thirty", "Ninety Nine", "Chapter C", "CCLXXXVIII", "Chapter VIIII"] {
            assert_eq!(label_of(&format!("{number}\nThe Storm")), (number, "The Storm"));
        }
        for name in ["Twenty Tales", "Twenty-Ten", "One Two", "Forty Thieves", "Civil", "Lili", "LLC", "Part Ill"] {
            assert_eq!(label_of(&format!("{name}\nThe Storm")).0, "", "{name}");
        }
    }

    #[test]
    fn a_word_is_a_roman_numeral_only_in_the_right_order() {
        let units = ["", "I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX"];
        let tens = ["", "X", "XX", "XXX", "XL", "L", "LX", "LXX", "LXXX", "XC"];
        for n in 1..400 {
            let word = format!("{}{}{}", "C".repeat(n / 100), tens[n / 10 % 10], units[n % 10]);
            assert_eq!((roman(&word), roman(&word.to_lowercase())), (Some(n as u32), Some(n as u32)), "{word}");
        }
        assert_eq!(["IIII", "VIIII", "XXXX"].map(roman), [Some(4), Some(9), Some(40)]);
        for word in ["", "Civil", "civic", "ill", "Lili", "Vivi", "LLC", "IIIII", "IXI", "VV", "IIX", "XIé"] {
            assert_eq!(roman(word), None, "{word}");
        }
    }

    #[test]
    fn contents_from_headings_nest_chapters_in_their_parts() {
        let contents = |headings: &[(u8, &str)]| {
            let blocks = headings.iter().map(|(level, text)| Block { kind: Kind::Heading(*level), text: text.to_string(), ..Block::default() }).collect();
            let book = Book { chapters: vec![Chapter { title: String::new(), blocks }], ..Book::default() };
            book.headings().into_iter().map(|entry| (entry.title, entry.depth)).collect::<Vec<_>>()
        };
        let entries = |list: &[(&str, usize)]| list.iter().map(|(title, depth)| (title.to_string(), *depth)).collect::<Vec<_>>();
        assert_eq!(
            contents(&[(2, "Preface"), (1, "Part One.\nThe Sea"), (2, "Departure"), (3, "Aside"), (2, "Arrival"), (3, "Aside"), (1, "— TWO —\nThe Land"), (2, "PROLOGUE:\nHome")]),
            entries(&[("Preface", 0), ("Part One: The Sea", 0), ("Departure", 1), ("Arrival", 1), ("TWO: The Land", 0), ("PROLOGUE: Home", 1)])
        );
        assert_eq!(contents(&[(2, "1"), (1, "Loomings"), (3, "Aside"), (2, "2"), (1, "The Bag"), (3, "Aside"), (2, "Note")]), entries(&[("1", 0), ("Loomings", 0), ("2", 0), ("The Bag", 0), ("Note", 1)]));
        assert_eq!(contents(&[(1, "The Book"), (2, "One"), (2, "Two")]), entries(&[("The Book", 0), ("One", 0), ("Two", 0)]));
        assert_eq!(contents(&[(2, "One"), (2, "Two")]), entries(&[("One", 0), ("Two", 0)]));
    }
}
