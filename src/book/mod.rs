//! A book as the reader sees it, whatever format the file is in.

pub mod epub;
pub mod fb2;
pub mod html;
pub mod mobi;

pub use html::{Block, Kind, Mark};
use base64::Engine;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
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

#[derive(Clone, Debug, Default)]
pub struct Book {
    pub meta: Meta,
    pub chapters: Vec<Chapter>,
    pub toc: Vec<TocEntry>,
    /// The cover as the file stores it: JPEG, PNG, GIF or WebP bytes.
    pub cover: Option<Vec<u8>>,
    /// The publisher's own typefaces, as TrueType or OpenType files.
    pub fonts: Vec<Vec<u8>>,
    /// The file the book was read from, which keeps its pictures.
    pub file: PathBuf,
    /// Indexed access to the book's pictures so reading one never re-reads the whole file.
    pub images: Arc<ImageStore>,
    /// The book indents the first line of its paragraphs. One that does not sets them apart
    /// with space.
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
    Fb2 { path: PathBuf, file: Option<std::fs::File>, offsets: HashMap<String, (u64, usize)> },
}

impl ImageStore {
    pub(crate) fn epub(path: PathBuf) -> Arc<ImageStore> {
        Arc::new(ImageStore { inner: Mutex::new(ImageSource::Epub { path, archive: None }) })
    }

    pub(crate) fn mobi(first_image: usize, starts: Vec<u64>, len: u64) -> Arc<ImageStore> {
        Arc::new(ImageStore { inner: Mutex::new(ImageSource::Mobi { path: PathBuf::new(), file: None, first_image, starts, len }) })
    }

    pub(crate) fn fb2(offsets: HashMap<String, (u64, usize)>) -> Arc<ImageStore> {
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
                raw.retain(|b| !b.is_ascii_whitespace());
                base64::engine::general_purpose::STANDARD.decode(&raw).ok()
            }
            ImageSource::None => image(fallback_file, name),
        }
    }
}

pub fn format_of(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    EXTENSIONS.into_iter().find(|e| *e == ext)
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
    book.file = path.to_path_buf();
    if format == "epub" {
        book.images = ImageStore::epub(path.to_path_buf());
    } else {
        book.images.bind(path);
    }
    Ok(book)
}

/// A picture's bytes, read from the book's file when the page needs them. `name` is a
/// picture block's `image`.
pub fn image(file: &Path, name: &str) -> Option<Vec<u8>> {
    match format_of(file)? {
        "epub" => epub::image(file, name),
        "fb2" => fb2::image(file, name),
        _ => mobi::image(file, name),
    }
}

impl Book {
    /// Fills what a file left out, so every book has a title, chapters with names and a
    /// table of contents.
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
                chapter.title = self.toc.iter().rev().find(|t| t.chapter <= i).map(|t| t.title.clone()).unwrap_or_default();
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
                    toc.push(TocEntry { title: b.text.replace('\n', ": "), chapter, block, depth: 0 });
                }
            }
            if toc.len() == before && !c.title.is_empty() {
                toc.push(TocEntry { title: c.title.clone(), chapter, block: 0, depth: 0 });
            }
        }
        toc
    }

    pub fn words(&self) -> usize {
        self.chapters.iter().flat_map(|c| &c.blocks).map(|b| b.text.split_whitespace().count()).sum()
    }
}
