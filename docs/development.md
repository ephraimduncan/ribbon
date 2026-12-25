# Development

## Tools of a debug build

A debug build draws a screen without a window. This command writes a picture and an element tree of one scene:

```sh
cargo run -- --scene covers --size 1440x900 --snap covers.png --tree covers.json
```

The scenes are `first-run`, `empty`, `covers`, `table`, `highlights`, `reader`, `book`, `reader-scroll`, `reader-night`, `reader-bible`, `text`, `fetch`, `stats`, `book-stats` and `states`.

To open your own file in a scene:

```sh
RIBBON_BOOK=book.epub RIBBON_AT="Chapter 2" cargo run -- --scene book --snap book.png
```

`RIBBON_AT` is the name of an entry in the contents, or some words of the text.

To see what the reader makes of each book in a folder, use a debug build:

```sh
cargo run -- --survey ~/Books/Ribbon
cargo run -- --survey ~/Books/Ribbon --dump "Moby"
```

The first command prints one line of counts for each book: the headings, the quotations, the pictures and the joined words. The second command also prints each block of the books that have `Moby` in their file names.

To see what the search of the text finds in a library, use a debug build:

```sh
cargo run -- --search ~/Books/Ribbon --for "loyalty father"
cargo run -- --search ~/Books/Ribbon --for "John 14:12"
```

The command reads the library and does not change it. It makes the index in the temporary folder, or in the file that `RIBBON_INDEX` names. Then it prints the books that have all of the words, with the best three places in each book. For a Bible reference, it also prints the places that quote the verse. Add `--book ID` to print each place in one book.

## Logo

`assets/logo/ribbon.svg` is the mark: a bookmark drawn in ink. `assets/logo/icon.png` is the app icon that the Dock, the taskbar and the window switchers show. The Paper design file has the source of the two files: the board "Ribbon — logo explorations" (08 Sketch) and the board "Ribbon — app icon".

## Files from other projects

- `assets/fonts`: Literata, Newsreader and Inter, with their SIL Open Font License texts.
- `assets/bibles`: the text of each version of the Bible, as gzip of JSON. The World English Bible comes from bible.helloao.org. The other versions come from FlowCast, and most of them have a copyright.
- `fixtures/moby-dick.html`: the first chapters of Moby-Dick from the Standard Ebooks edition (CC0).
- `fixtures/covers`: the cover or the title page of the first edition of each book. `fixtures/covers/README.md` gives the source of each picture.

## Windows installer

The `Windows` workflow makes the installer on GitHub for each pull request and for each push to `main`. To get it, open a run of the workflow and download `Ribbon-<version>-setup.exe` from the artifacts.

To make the installer on a Windows computer, install [Inno Setup](https://jrsoftware.org/isinfo.php). Then run these commands:

```sh
cargo build --release --locked
iscc scripts/windows-installer.iss
```

The installer has no signature, thus Windows SmartScreen shows a warning when you open it.
