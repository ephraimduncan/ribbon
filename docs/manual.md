# Ribbon manual

## Add books

**Add books** in the toolbar copies books to the library. Cmd-O does the same. On macOS, the **File** menu has the item **Add Books…**. You can also drop files on the window.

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

A place that quotes a verse also opens the Bible at that verse. A narrow window shows the Bible and not the search panel. At the end of the chapter, the Bible shows each verse of the chapter that your books quote, with the number of books. Select a verse to see the places that quote it.

When the field is empty and the menu shows **All books**, the page also shows the five verses that the most books quote. Select one to see the places.

Ribbon reads the text of each book one time and keeps an index in its cache folder, not in the library. When you add or change a book, Ribbon reads that book again. While Ribbon reads, the sidebar shows the number of books that it read.

## Keys in the reader

On Windows and Linux, press Ctrl in the place of Cmd.

| Key | Action |
| --- | --- |
| Down, Up | Scroll one line down or up, or turn one page in paged layouts. Manual scrolling pauses auto-scroll. |
| Right, Page Down, Space | Next page |
| Left, Page Up, Shift-Space | Previous page |
| Space (auto-scroll layout) | Start or stop the scroll |
| Cmd-Z | Remove the last highlight, or take back the last change of the marks in the Bible |
| Cmd-[ | Go back to the page that you left with a link, the contents or the search |
| Cmd-D | Add a bookmark to the page, or remove it |
| Cmd-F | Search in the book. **Search all books** in that panel looks for the same words in each book. |
| Cmd-Shift-F | Start or stop the zen mode |
| Escape | Close the open panel, then close the Bible, then stop the zen mode, then go back to the library |

## Zen mode

**Zen** in the toolbar of the reader starts the zen mode. The window goes to full screen and shows only the text of the book. Ribbon does not show the running heads, the page numbers or the progress through the book. To see the toolbar, move the pointer to the top of the screen.

To stop the zen mode, press Escape or press **Zen** again. Then the window goes out of full screen. Cmd-Shift-F also starts and stops the zen mode. On macOS, the **View** menu has the item **Zen Mode**.

## Shelves

To move a book to a shelf, drag its cover to the shelf in the sidebar. In the table, drag the row of the book. If the book is one of the selected books, all of the selected books move. **Not on a shelf** removes a book from its shelf. **Move to shelf** in the menu of a book does the same.

## Series

The page of a series shows the books in the sequence of their numbers. The menu above the covers has other sequences. At the end of a book, the scroll layout shows the next book of the series. A press on that book opens it. Ribbon uses the number of each book in the series. **Edit…** in the menu of a book sets the series and the number.

## Zoom

Cmd-Plus and Cmd-Minus make all of the window larger or smaller, from 80% to 130%. Cmd-0 sets it back to 100%. On macOS, the **View** menu has the same three items. The text of a book also becomes larger, in addition to the size that you set in the reader. The library keeps the zoom.

## Highlights

Select text in a book to get the menu. A press on one of the six colours marks the text. The three letters set the stroke: a band of colour, a line below the text, or a line through it. Ribbon remembers the last colour and stroke. A press on a highlight in the text opens the same menu for that highlight. Use it to change the colour or the stroke, to edit the note, or to remove the highlight.

**Highlights** in the sidebar shows the highlights of all of the books. **Export…** saves the highlights that the page shows as a Markdown file. To export only some of them, type words in the search field first.

## Bible

**Aa** in the toolbar has the switch **Bible**. The switch is off at first. When it is on, the toolbar has the word **Bible**, which opens the Bible on the right of the book.

Select a reference in a book, for example `John 14:12` or `Luke 22:28, 29`. The menu then has the item **Open John 14:12**. The Bible opens at that chapter, and the verse of the reference has a gray background. Ribbon also reads short names such as `1 Cor. 13:4-7`, and a chapter with no verse such as `Ps 23`.

The name of the chapter at the top of the Bible opens a panel with three lists: **Book**, **Chapter** and **Verse**. The two arrows go to the chapter before and to the chapter after. The short name of the version opens the list of the 31 versions. Ribbon remembers the version and the chapter.

Select text in the Bible to get a menu with the six colours, the three strokes, **Copy** and **Remove**. **Copy** puts the reference and the version below the words, for example `John 14:12 KJV`. Cmd-C copies only the words. A mark is on full verses, and it stays when you change the version. To change the width of the Bible, drag its left edge. A double click on the edge gives the first width again.

## Statistics

Ribbon counts the time from one move through a book to the next, and the words that you pass in that time. A pause of more than five minutes is not counted. **Statistics** in the sidebar shows the totals, the last 30 days and each book. **Statistics…** in the menu of a book shows that book only.

**Year** at the top of the page shows one year: the totals, the time of each week, the books that you finished and the other books that you read. The two arrows go to the other years. Ribbon uses the words that you read to find the day on which you finished a book. A later look into the book does not change that day. A book that you set to **Finished** but did not read in Ribbon does not show here.

## Backup

**Backup** at the foot of the sidebar makes a private repository on your GitHub account. It uses the `gh` tool, which must be installed and signed in. The repository holds the book files, the covers and `library.json`: the metadata, the highlights, the notes, the bookmarks, the reading positions and the statistics. After that, Ribbon commits and pushes the library one time each day. Another press on **Backup** does it immediately. A new file larger than 95 MB stays out of the backup, because GitHub refuses large files. The sidebar shows the names of these files below **Backup**.

On a new machine, use **Restore a backup from GitHub…** on the first screen. You can also clone the repository and choose its folder as the library.

## Books from another library

**Import books from another library…** on the first screen fetches the books of a different person from the GitHub backup of that person. Paste the link to the repository, for example `https://github.com/ada/ribbon-library`. Your GitHub account must have access to that repository.

Ribbon gets the book files, the shelves, the covers and the metadata, with the tags and the custom columns. It does not get the highlights, the notes, the bookmarks, the reading positions, the ratings, the statuses, the statistics, the saved searches or the settings. The new library is yours. It has no backup until you start one.

## Find books

**Find books…** in the toolbar searches Project Gutenberg for public-domain books. Type words, press **Search**, and press **Download** on a result. Ribbon downloads the EPUB and puts it in the library, on the shelf you are on. No account is needed. Books that are not in the public domain are not here. Add those files yourself.

## Metadata

**Fetch metadata** asks Apple Books, Goodreads, Open Library and Library Genesis. Goodreads and Library Genesis have no interface for programs. Ribbon reads the pages that their websites show, and a change to a website can stop that source. From Library Genesis, Ribbon reads only the list of results: the title, the authors, the year and the cover.
