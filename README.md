## Ribbon

Ribbon is a desktop ebook reader for macOS, Windows and Linux. Your library is a folder on your computer, and your highlights and notes stay in that folder.

- EPUB, MOBI, AZW3 and FB2 books, in pages or in a scroll
- Highlights in six colors, with notes
- A Bible beside the book, in 31 versions, that opens at the verse you select
- A search of the text of all of your books, and of the places that quote a verse
- Four themes and three typefaces for the page
- A zen mode that shows only the text
- Reading statistics for each day and for each book
- A backup of your library to a private GitHub repository
- Public-domain books from Project Gutenberg.

Ribbon uses Rust and [Rune](https://github.com/anomalyco/rune).

<p align="center">
<img src="assets/screenshot.png" width="750" alt="The library of Ribbon, with Moby-Dick at the top and the covers of four books below">
</p>

## Run Ribbon

At this time, Ribbon has no download. Install [Rust](https://rustup.rs) and clone this repository. Then run this command in the folder of the repository:

```sh
cargo run
```

The first run asks where to put the library. The default is `~/Books/Ribbon`.

## The Library Is a Folder

- Ribbon puts a copy of each book that you open in the library folder. The original file stays where it was.
- A shelf is a subfolder. You can make a shelf in Ribbon or in the file manager.
- `library.db` holds the highlights, the notes, the reading positions and the metadata.
- Ribbon reads EPUB, MOBI, AZW3 and FB2 files. It cannot open a file that has DRM.

## Learn More

The [manual](docs/manual.md) tells you how to use each part of Ribbon: the search, the keys of the reader, the highlights, the statistics and the backup.

[Development](docs/development.md) tells you how to do a check of the screens against the design. It also has the list of the files from other projects.
