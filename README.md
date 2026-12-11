<img src="assets/logo/icon.png" width="128" alt="The Ribbon icon: a bookmark drawn in ink">

# Ribbon

Ribbon is a desktop ebook reader for macOS, Windows and Linux. It uses Rust and [Rune](https://github.com/anomalyco/rune).

## Run it

```sh
cargo run
```

The first run asks where to put the library. The default is `~/Books/Ribbon`.

## The library is a folder

- Ribbon puts a copy of each book that you open in the library folder. The original file stays where it was.
- A shelf is a subfolder. You can make a shelf in Ribbon or in the file manager.
- `library.db` holds the highlights, the notes, the reading positions and the metadata.
- Ribbon reads EPUB, MOBI, AZW3 and FB2 files. It cannot open a file that has DRM.

## Search

The search field accepts words and `field:value` terms.

| Term | Result |
| --- | --- |
| `eliot` | Books with this word in the title, the author, the series, the tags or a custom column |
| `author:eliot tag:sea` | Books that agree with the two terms |
| `author:"george eliot"` | A value with a space |
| `title:=Walden` | The full field, not a part of it |
| `rating:>=4` | A comparison: `<`, `<=`, `>`, `>=` or `=` |
| `is:unread`, `is:reading`, `is:want`, `is:finished` | The status of the book |
| `added:month` | Books added in this period: `today`, `week`, `month`, `year` or a number of days such as `30d` |
| `-tag:poetry`, `not tag:poetry` | Books that do not agree with the term |
| `author:tolstoy or author:gogol` | Books that agree with one of the two sides |
| `source:gutenberg` | The name of a custom column in lower case, with `-` for each space |

**Save search** keeps the query in the sidebar.

## Search the text

**Search the text** in the sidebar finds words in the text of all of the books. Ribbon shows each paragraph that has all of the words. It also finds other forms of a word: `pray` also finds `prayed` and `praying`. A gray band marks the words that Ribbon found.

| Words | Result |
| --- | --- |
| `loyalty father` | Each paragraph that has the two words |
| `"touch not mine anointed"` | The words in this sequence |
| `anoint*` | Words that start with `anoint` |
| `faith -works` | Paragraphs with `faith` that do not have `works` |
| `prayer OR fasting` | Paragraphs with one of the two words |
| `John 14:12`, `Psalm 23` | The places where a book quotes the verse or the chapter |

The books with the most places come first, with the three best places of each book. **All 15 places, in order** shows each place of that book. The menu beside the field keeps the search on one shelf. Select a place to open the book there. The search panel of the reader then shows the other places in that book.

A place that quotes a verse also opens the Bible at that verse. At the end of the chapter, the Bible shows each verse of the chapter that your books quote, with the number of books. Select a verse to see the places that quote it.

Ribbon reads the text of each book one time and keeps an index in its cache folder, not in the library. When you add or change a book, Ribbon reads that book again. While Ribbon reads, the sidebar shows the number of books that it read.
## Keys in the reader

| Key | Action |
| --- | --- |
| Right, Page Down, Space | Next page |
| Left, Page Up, Shift-Space | Previous page |
| Space (auto-scroll layout) | Start or stop the scroll |
| Cmd-Z | Remove the last highlight |
| Cmd-F | Search in the book |
| Cmd-Shift-F | Start or stop the zen mode |
| Escape | Close the open panel, then close the Bible, then stop the zen mode, then go back to the library |

## Zen mode

**Zen** in the toolbar of the reader starts the zen mode. The window goes to full screen and shows only the text of the book. Ribbon does not show the running heads, the page numbers or the progress through the book. To see the toolbar, move the pointer to the top of the screen.

To stop the zen mode, press Escape or press **Zen** again. Then the window goes out of full screen. Cmd-Shift-F also starts and stops the zen mode. On macOS, the **View** menu has the item **Zen Mode**.

## Zoom

Cmd-Plus and Cmd-Minus make all of the window larger or smaller, from 80% to 130%. Cmd-0 sets it back to 100%. On macOS, the **View** menu has the same three items. The text of a book also becomes larger, in addition to the size that you set in the reader. The library keeps the zoom.

## Highlights

Select text in a book to get the menu. A press on one of the six colours marks the text. The three letters set the stroke: a band of colour, a line below the text, or a line through it. Ribbon remembers the last colour and stroke. A press on a highlight in the text opens the same menu for that highlight. Use it to change the colour or the stroke, to edit the note, or to remove the highlight.

## Bible

**Aa** in the toolbar has the switch **Bible**. The switch is off at first. When it is on, the toolbar has the word **Bible**, which opens the Bible on the right of the book.

Select a reference in a book, for example `John 14:12` or `Luke 22:28, 29`. The menu then has the item **Open John 14:12**. The Bible opens at that chapter, and the verse of the reference has a gray background. Ribbon also reads short names such as `1 Cor. 13:4-7`, and a chapter with no verse such as `Ps 23`.

The name of the chapter at the top of the Bible opens a panel with three lists: **Book**, **Chapter** and **Verse**. The two arrows go to the chapter before and to the chapter after. The short name of the version opens the list of the 31 versions. Ribbon remembers the version and the chapter.

Select text in the Bible to get a menu with the six colours, the three strokes, **Copy** and **Remove**. A mark is on full verses, and it stays when you change the version. To change the width of the Bible, drag its left edge. A double click on the edge gives the first width again.
## Statistics

Ribbon counts the time from one move through a book to the next, and the words that you pass in that time. A pause of more than five minutes is not counted. **Statistics** in the sidebar shows the totals, the last 30 days and each book. **Statistics…** in the menu of a book shows that book only.

## Backup

**Back up to GitHub…** at the foot of the sidebar makes a private repository on your GitHub account. It uses the `gh` tool, which must be installed and signed in. The repository holds the book files, the covers and `library.json`: the metadata, the highlights, the notes, the bookmarks, the reading positions and the statistics. After that, Ribbon commits and pushes the library one time each day. A press on **Backup** in the sidebar does it immediately. A book file larger than 95 MB stays out of the backup, because GitHub refuses it.

On a new machine, use **Restore a backup from GitHub…** on the first screen. You can also clone the repository and choose its folder as the library.

## Books from another library

**Import books from another library…** on the first screen fetches the books of a different person from the GitHub backup of that person. Paste the link to the repository, for example `https://github.com/ada/ribbon-library`. Your GitHub account must have access to that repository.

Ribbon gets the book files, the shelves, the covers and the metadata, with the tags and the custom columns. It does not get the highlights, the notes, the bookmarks, the reading positions, the ratings, the statuses, the statistics, the saved searches or the settings. The new library is yours. It has no backup until you start one.

## Find books

**Find books…** in the toolbar searches Project Gutenberg for public-domain books. Type words, press **Search**, and press **Download** on a result. Ribbon downloads the EPUB and puts it in the library, on the shelf you are on. No account is needed. Books that are not in the public domain are not here. Add those files yourself.

## Metadata

**Fetch metadata** asks Apple Books, Goodreads, Open Library and Library Genesis. Goodreads and Library Genesis have no interface for programs. Ribbon reads the pages that their websites show, and a change to a website can stop that source. From Library Genesis, Ribbon reads only the list of results: the title, the authors, the year and the cover.

## Check the screens against the design

A debug build draws each screen without a window. `design/boards.json` holds the ten boards of the design file as Paper gives them: the rectangle, the text and the computed styles of each node.

```sh
scripts/check_screens.sh
```

The script puts a PNG and an element tree for each scene in `target/screens`. Then `scripts/check_board.py` compares each tree with its board.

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
- `fixtures/covers`: cover thumbnails from Standard Ebooks (CC0).
