//! A book as the reader sees it, whatever format the file is in.

pub mod epub;
pub mod fb2;
pub mod html;
pub mod mobi;

pub use html::{Block, Kind, Mark};
use std::path::{Path, PathBuf};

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
    /// The book indents the first line of its paragraphs. One that does not sets them apart
    /// with space.
    pub indented: bool,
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
