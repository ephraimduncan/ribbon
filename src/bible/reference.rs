use super::books::{BOOKS, Book, Passage, has_verse, last_verse};
use std::ops::Range;

pub fn find(text: &str) -> Option<Passage> {
    all(text).next().map(|(_, passage)| passage)
}

/// The reference that is all of the text, such as a search for "John 14:12".
pub fn whole(text: &str) -> Option<Passage> {
    let text = text.trim();
    all(text).next().filter(|(at, _)| at.start == 0 && at.end == text.len()).map(|(_, passage)| passage)
}

/// Each reference in the text, with the bytes it takes. A reference to more than one chapter, such as "Rom. 3:23; 6:23",
/// gives a passage for each chapter, and the bytes of each start at the name of the book.
pub fn all(text: &str) -> impl Iterator<Item = (Range<usize>, Passage)> + '_ {
    // Each reference contains a figure, so none starts after the last figure.
    let last = text.rfind(|c: char| c.is_ascii_digit()).unwrap_or(0);
    let mut from = 0;
    std::iter::from_fn(move || {
        let mut before = text[..from].chars().next_back().unwrap_or(' ');
        for (at, c) in text.get(from..last).unwrap_or_default().char_indices() {
            let at = from + at;
            if !before.is_alphanumeric()
                && c.is_alphanumeric()
                && let Some(found) = BOOKS.iter().enumerate().find_map(|(book, named)| passages(&text[at..], book, named))
            {
                from = at + found.last().map_or(0, |(end, _)| *end);
                return Some(found.into_iter().map(move |(end, passage)| (at..at + end, passage)));
            }
            before = c;
        }
        from = text.len();
        None
    })
    .flatten()
}

/// How the text writes the chapter and the verse: "3:16", "3.16" or "iii. 16".
#[derive(Clone, Copy, PartialEq)]
enum Style {
    Colon,
    Dot,
    Roman,
}

/// The passages of the reference that the text starts with, each with the byte where it ends.
fn passages(text: &str, book: usize, named: &Book) -> Option<Vec<(usize, Passage)>> {
    let mut scan = Scan(text);
    scan.name(named)?;
    let last_word = named.name.rsplit(' ').next().unwrap_or(named.name).to_ascii_lowercase();
    let full = text[..text.len() - scan.0.len()].to_ascii_lowercase().ends_with(&last_word);
    let point = scan.eat(&["."]);
    let ends_sentence = scan.spaces() && point && full;
    let mut style = if scan.0.starts_with(|c: char| c.is_ascii_digit()) { Style::Colon } else { Style::Roman };
    let with_verse = scan.attempt(|scan| {
        let chapter = scan.chapter(named, style)?;
        if style == Style::Colon && scan.0.trim_start().starts_with('.') {
            style = Style::Dot;
        }
        let verse = if scan.mark(style) {
            scan.verse(book, chapter)?
        } else {
            (style != Style::Roman && scan.before_a_verse()).then_some(())?;
            scan.verse_alone(book, chapter)?
        };
        Some((chapter, Some(verse)))
    });
    let (chapter, verse) = with_verse.or_else(|| {
        (!ends_sentence).then_some(())?;
        if named.chapters == 1 {
            scan.verse_word();
            return Some((1, Some(scan.verse_alone(book, 1)?)));
        }
        Some((scan.chapter(named, Style::Colon)?, None))
    })?;
    let mut found = Vec::new();
    let mut next = Some((chapter, verse));
    while let Some((chapter, verse)) = next {
        let passages = match verse {
            Some(verse) => scan.verses(book, chapter, verse, style),
            None => vec![Passage::chapter(book, chapter)],
        };
        let end = text.len() - scan.0.len();
        found.extend(passages.into_iter().map(|passage| (end, passage)));
        next = scan.attempt(|scan| {
            scan.spaces();
            scan.eat(&[";", ",", ".;", ".,"]).then_some(())?;
            scan.spaces();
            let (chapter, verse) = scan.chapter_and_verse(book, style)?;
            Some((chapter, Some(verse)))
        });
    }
    Some(found)
}

#[derive(Clone, Copy)]
struct Scan<'a>(&'a str);

impl Scan<'_> {
    /// The rest of a list of verses that starts with the verse. A range into a later chapter adds a passage for each chapter.
    fn verses(&mut self, book: usize, chapter: u16, verse: u16, style: Style) -> Vec<Passage> {
        let mut found = vec![Passage::chapter(book, chapter)];
        let mut next = Some(verse);
        while let Some(first) = next {
            let from = found.last().map_or(chapter, |passage| passage.chapter);
            let (to, last) = self.range_end(book, from, first, style).unwrap_or((from, first));
            for chapter in from..=to {
                if chapter > from {
                    found.push(Passage::chapter(book, chapter));
                }
                let first = if chapter == from { first } else { 1 };
                let last = if chapter == to { last } else { last_verse(book, chapter).max(first) };
                found.last_mut().unwrap().verses.extend(first..=last);
            }
            next = self.attempt(|scan| {
                scan.spaces();
                scan.eat(&[",", ".,"]).then_some(())?;
                scan.spaces();
                scan.verse_alone(book, to)
            });
        }
        found
    }

    fn range_end(&mut self, book: usize, chapter: u16, verse: u16, style: Style) -> Option<(u16, u16)> {
        self.attempt(|scan| {
            let spaced = scan.spaces();
            scan.eat(&["-", "–", "—", "\u{2010}", "\u{2011}"]).then_some(())?;
            scan.spaces();
            if let Some(end) = scan.attempt(|scan| scan.chapter_and_verse(book, style)) {
                return (end >= (chapter, verse)).then_some(end);
            }
            let mut last = scan.verse_alone(book, chapter)?;
            // "26-7" is short for "26-27".
            if last < verse && !spaced {
                last += verse - verse % if last < 10 { 10 } else { 100 };
            }
            (last >= verse && has_verse(book, chapter, last)).then_some((chapter, last))
        })
    }

    fn chapter_and_verse(&mut self, book: usize, style: Style) -> Option<(u16, u16)> {
        let chapter = self.chapter(&BOOKS[book], style)?;
        self.mark(style).then_some(())?;
        Some((chapter, self.verse(book, chapter)?))
    }

    fn chapter(&mut self, book: &Book, style: Style) -> Option<u16> {
        let mut chapters = 1..=book.chapters;
        if style != Style::Roman {
            return self.number().filter(|chapter| chapters.contains(chapter));
        }
        let letters = self.0.find(|c| !"ivxlcIVXLC".contains(c)).unwrap_or(self.0.len());
        let (written, rest) = self.0.split_at(letters);
        let chapter = chapters.find(|&chapter| !written.is_empty() && roman(chapter).eq_ignore_ascii_case(written))?;
        self.0 = rest;
        Some(chapter)
    }

    /// The mark between a chapter and its verse. A point with a space after it ends a sentence, but not after "iii".
    fn mark(&mut self, style: Style) -> bool {
        self.attempt(|scan| {
            scan.spaces();
            let colon = scan.eat(&[":"]);
            if !colon && (style == Style::Colon || !scan.eat(&["."])) {
                return None;
            }
            let ends_sentence = scan.spaces() && !colon && style == Style::Dot;
            (!ends_sentence && scan.0.starts_with(|c: char| c.is_ascii_digit())).then_some(())
        })
        .is_some()
    }

    /// A verse, with the letter of its part as in "16b", or the "ff" for the verses after it.
    fn verse(&mut self, book: usize, chapter: u16) -> Option<u16> {
        let verse = self.number().filter(|&verse| has_verse(book, chapter, verse))?;
        self.attempt(|scan| {
            scan.eat(&["ff", "f", "a", "b", "c", "d", "ᵃ", "ᵇ", "ᶜ", "ᵈ"]).then_some(())?;
            (!scan.0.starts_with(char::is_alphanumeric)).then_some(())
        });
        Some(verse)
    }

    /// A verse with no chapter before it. The number can also be the start of "1 John", "4:2" or "3,000".
    fn verse_alone(&mut self, book: usize, chapter: u16) -> Option<u16> {
        if BOOKS.iter().any(|book| Scan(self.0).name(book).is_some()) {
            return None;
        }
        let verse = self.verse(book, chapter)?;
        let thousands = self.0.strip_prefix(',').and_then(|rest| rest.get(..3)?.parse().ok()).is_some_and(|more| !has_verse(book, chapter, more));
        (!thousands && !Scan(self.0).mark(Style::Dot)).then_some(verse)
    }

    fn attempt<T>(&mut self, f: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        let from = *self;
        let found = f(self);
        if found.is_none() {
            *self = from;
        }
        found
    }

    fn eat(&mut self, words: &[&str]) -> bool {
        let Some(word) = words.iter().find(|word| self.0.get(..word.len()).is_some_and(|start| start.eq_ignore_ascii_case(word))) else { return false };
        self.0 = &self.0[word.len()..];
        true
    }

    fn spaces(&mut self) -> bool {
        let rest = self.0.trim_start();
        let any = rest.len() < self.0.len();
        self.0 = rest;
        any
    }

    fn spaces_then_digit(mut self) -> bool {
        self.spaces();
        self.0.starts_with(|c: char| c.is_ascii_digit())
    }

    fn number(&mut self) -> Option<u16> {
        let figures = self.0.find(|c: char| !c.is_ascii_digit()).unwrap_or(self.0.len());
        if !(1..=3).contains(&figures) {
            return None;
        }
        let number = self.0[..figures].parse().ok()?;
        self.0 = &self.0[figures..];
        Some(number)
    }

    #[inline(always)]
    fn name(&mut self, book: &Book) -> Option<()> {
        let name = match book.name.split_once(' ') {
            Some((number, name)) if number.len() == 1 => {
                let written: &[&str] = match number {
                    "1" => &["first", "1st", "1", "i"],
                    "2" => &["second", "2nd", "2", "ii"],
                    _ => &["third", "3rd", "3", "iii"],
                };
                let mut isaiah = *self;
                self.eat(written).then_some(())?;
                if isaiah.eat(&["isa"]) && !isaiah.0.starts_with(char::is_alphabetic) {
                    return None;
                }
                self.spaces();
                name
            }
            _ => book.name,
        };
        std::iter::once(&name).chain(book.short).find_map(|name| {
            self.attempt(|scan| {
                let written = scan.0;
                scan.eat(&[*name]).then_some(())?;
                let strict = book.short.contains(name) && name.starts_with(char::is_uppercase);
                (!scan.0.starts_with(char::is_alphabetic) && (!strict || written.starts_with(*name) && scan.then_a_verse(book))).then_some(())
            })
        })
    }

    fn then_a_verse(mut self, book: &Book) -> bool {
        let point = self.eat(&["."]);
        self.spaces();
        if point && self.chapter(book, Style::Roman).is_some() {
            return self.mark(Style::Roman);
        }
        self.number().is_some() && self.eat(&[":"]) && self.spaces_then_digit()
    }

    fn before_a_verse(&mut self) -> bool {
        let spaced = self.spaces();
        if spaced {
            self.verse_word();
        }
        spaced
    }

    fn verse_word(&mut self) {
        if self.eat(&["verses", "verse", "vv", "vs", "v"]) {
            self.eat(&["."]);
            self.spaces();
        }
    }
}

fn roman(mut number: u16) -> String {
    let mut written = String::new();
    for (value, letters) in [(100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")] {
        while number >= value {
            written += letters;
            number -= value;
        }
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> String {
        find(text).map_or("none".into(), |passage| passage.label())
    }

    fn each(text: &str) -> Vec<String> {
        all(text).map(|(_, passage)| passage.label()).collect()
    }

    #[test]
    fn a_chapter_and_a_verse_are_found_however_they_are_joined() {
        assert_eq!(found("Luke 10:10"), "Luke 10:10");
        assert_eq!(found("Luke 5 5"), "Luke 5:5");
        assert_eq!(found("Jn 3.16"), "John 3:16");
        assert_eq!(found("Luke 22 v 19"), "Luke 22:19");
        assert_eq!(found("Luke 22 verse 19"), "Luke 22:19");
        assert_eq!(found("Psalm 119:105"), "Psalm 119:105");
    }

    #[test]
    fn more_than_one_verse_is_a_range_or_a_list() {
        assert_eq!(found("Ezekiel 28:12, 13"), "Ezekiel 28:12–13");
        assert_eq!(found("1 Cor. 13:4-7"), "1 Corinthians 13:4–7");
        assert_eq!(found("I Kings 1:5, 7"), "1 Kings 1:5, 7");
        assert_eq!(found("Matt 26:47, 48"), "Matthew 26:47–48");
        assert_eq!(found("see John 3:16, 4:2 too"), "John 3:16");
        for (text, label) in [
            ("John 3:16, 18-20", "John 3:16, 18–20"),
            ("John 3:16 – 17", "John 3:16–17"),
            ("John 3:16\u{2011}18", "John 3:16–18"),
            ("John 3:16\u{2010}18", "John 3:16–18"),
            ("John 3:16b-18", "John 3:16–18"),
            ("John 3:16a, 17", "John 3:16–17"),
            ("John 3:16ᵃ, 17", "John 3:16–17"),
            ("John 3:16-3:18", "John 3:16–18"),
            ("Genesis 1:26-7", "Genesis 1:26–27"),
            ("Psalm 119:105-12", "Psalm 119:105–112"),
        ] {
            assert_eq!(whole(text).map(|passage| passage.label()).as_deref(), Some(label), "{text}");
        }
    }

    #[test]
    fn a_reference_into_a_later_chapter_has_a_passage_for_each() {
        for (text, labels) in [
            ("(Rom. 3:23; 6:23; 8:1)", &["Romans 3:23", "Romans 6:23", "Romans 8:1"][..]),
            ("Rom. 3:23, 6:23", &["Romans 3:23", "Romans 6:23"]),
            ("Jn 3.16, 17; 4.2", &["John 3:16–17", "John 4:2"]),
            ("Num. 21; 32:33", &["Numbers 21", "Numbers 32:33"]),
            ("Matt. 5:3ff; 6:9; Luke 11:2", &["Matthew 5:3", "Matthew 6:9", "Luke 11:2"]),
            ("Matt. 5:3f., 9; 6:9ff.; 7:7", &["Matthew 5:3, 9", "Matthew 6:9", "Matthew 7:7"]),
            ("Rom. 3:23; 1 Cor. 13:4", &["Romans 3:23", "1 Corinthians 13:4"]),
            ("Genesis 1:1-2:3", &["Genesis 1:1–31", "Genesis 2:1–3"]),
            ("Isaiah 52:13–53:12", &["Isaiah 52:13–15", "Isaiah 53:1–12"]),
            ("Matthew 5:1-7:29", &["Matthew 5:1–48", "Matthew 6:1–34", "Matthew 7:1–29"]),
            ("John 3:16-2:5", &["John 3:16"]),
        ] {
            assert_eq!(each(text), labels, "{text}");
        }
        let text = "See Rom. 3:23; 6:23.";
        assert_eq!(all(text).map(|(at, _)| &text[at]).collect::<Vec<_>>(), ["Rom. 3:23", "Rom. 3:23; 6:23"]);
    }

    #[test]
    fn a_chapter_can_be_a_roman_number_when_a_verse_follows() {
        for (text, labels) in [
            ("(1) John viii. 12.", &["John 8:12"][..]),
            ("Ps. cxix. 105", &["Psalm 119:105"]),
            ("1 Cor. xiii. 4-7", &["1 Corinthians 13:4–7"]),
            ("John III:16", &["John 3:16"]),
            ("Is. liii. 5", &["Isaiah 53:5"]),
            ("Matt. v. 3, 5; vi. 9", &["Matthew 5:3, 5", "Matthew 6:9"]),
            ("Isa. lii. 13–liii. 12", &["Isaiah 52:13–15", "Isaiah 53:1–12"]),
            ("Go to John v if you can. 5 men came.", &[]),
            ("Mark I will. 5 things", &[]),
            ("The Mark I 30 times", &[]),
            ("Is v. 5 for us?", &[]),
            ("Luke vv. 3", &[]),
        ] {
            assert_eq!(each(text), labels, "{text}");
        }
    }

    #[test]
    fn a_number_that_is_not_a_verse_of_the_chapter_is_left_out() {
        for (text, labels) in [
            ("In Luke 5 500 people came", &["Luke 5"][..]),
            ("In Acts 2 3,000 people were saved", &["Acts 2"]),
            ("Isaiah 52:40", &["Isaiah 52"]),
            ("John 3:0", &["John 3"]),
            ("Jude 40", &[]),
            ("Acts 1:15 — 120 people were there", &["Acts 1:15"]),
            ("John 3:16, 1.5 billion people", &["John 3:16"]),
            ("Psalm 119:9,105", &["Psalm 119:9, 105"]),
            ("Psalm 90:4, 1,000 years", &["Psalm 90:4"]),
            ("Genesis 1:26 – 7 days", &["Genesis 1:26"]),
            ("Psalm 51:21", &["Psalm 51:21"]),
        ] {
            assert_eq!(each(text), labels, "{text}");
        }
    }

    #[test]
    fn a_point_with_a_space_after_it_ends_the_sentence() {
        for (text, labels) in [
            ("He read Acts 2. 3 men came.", &["Acts 2"][..]),
            ("Read Acts 2.\n3. Who spoke first?", &["Acts 2"]),
            ("John 3:16, 17. 3 more", &["John 3:16–17"]),
            ("Read Jude. 3 men came.", &[]),
            ("Read JUDE. 3 men came.", &[]),
            ("Read 2 John. 3 men came.", &[]),
            ("Read 2\u{a0}John. 3 men came.", &[]),
            ("Read Mark. 5 men came.", &[]),
            ("Mark. 5:30", &["Mark 5:30"]),
            ("Rom. 8", &["Romans 8"]),
            ("Phlm. 6", &["Philemon 1:6"]),
            ("John 3 .16", &["John 3:16"]),
        ] {
            assert_eq!(each(text), labels, "{text}");
        }
    }

    #[test]
    fn the_number_of_the_next_book_is_not_a_verse() {
        for (text, labels) in [
            ("John 3:16, 1 John 4:8", ["John 3:16", "1 John 4:8"]),
            ("Romans 8:28, 2 Corinthians 5:17", ["Romans 8:28", "2 Corinthians 5:17"]),
            ("Psalm 23 1 John 4:8", ["Psalm 23", "1 John 4:8"]),
            ("John 1:1 – 2 John 5", ["John 1:1", "2 John 1:5"]),
            ("Jude 3, 2 Peter 3:4", ["Jude 1:3", "2 Peter 3:4"]),
            ("John 3:16, 17. 2 Peter 3:4", ["John 3:16–17", "2 Peter 3:4"]),
        ] {
            assert_eq!(each(text), labels, "{text}");
        }
    }

    #[test]
    fn a_book_is_known_by_its_number_and_its_short_names() {
        assert_eq!(found("2 Samuel 3:20, 21"), "2 Samuel 3:20–21");
        assert_eq!(found("Second Samuel 3:20"), "2 Samuel 3:20");
        assert_eq!(found("1 John 4:8"), "1 John 4:8");
        assert_eq!(found("I John 4:8"), "1 John 4:8");
        assert_eq!(found("Isa. 5:20"), "Isaiah 5:20");
        assert_eq!(found("ISam. 5:2"), "1 Samuel 5:2");
        assert_eq!(found("IJohn 4:8"), "1 John 4:8");
        assert_eq!(found("2 Tim 4:10"), "2 Timothy 4:10");
        assert_eq!(found("Rev. 21:14"), "Revelation 21:14");
        assert_eq!(found("Song of Solomon 2:1"), "Song of Solomon 2:1");
        assert_eq!(found("Song of Sol. 2:1"), "Song of Solomon 2:1");
        assert_eq!(found("1 Sm 3:1"), "1 Samuel 3:1");
        assert_eq!(found("Phlm 6"), "Philemon 1:6");
        assert_eq!(found("…this do in remembrance of me.\nLuke 22:19"), "Luke 22:19");
    }

    #[test]
    fn a_short_name_that_is_also_a_word_needs_its_capital_and_a_verse() {
        assert_eq!(found("Is. 53:5"), "Isaiah 53:5");
        assert_eq!(found("Is 53:5"), "Isaiah 53:5");
        assert_eq!(found("Am 5:24"), "Amos 5:24");
        assert_eq!(found("1 Pt 3:1"), "1 Peter 3:1");
        for text in ["Is 5 enough?", "it is 5:30", "I am 6:1", "1 pt 3:1", "Is. 53"] {
            assert_eq!(found(text), "none", "{text}");
        }
    }

    #[test]
    fn a_chapter_alone_is_a_reference() {
        assert_eq!(found("Ps 23"), "Psalm 23");
        assert_eq!(found("Acts 2"), "Acts 2");
    }

    #[test]
    fn a_book_of_one_chapter_takes_a_verse_alone() {
        assert_eq!(found("Jude 3"), "Jude 1:3");
        assert_eq!(found("Philemon 6"), "Philemon 1:6");
        assert_eq!(found("Jude 1:3"), "Jude 1:3");
        assert_eq!(found("Jude v. 3"), "Jude 1:3");
        assert_eq!(found("Jude 3-5"), "Jude 1:3–5");
        assert_eq!(found("Jude 14, 15"), "Jude 1:14–15");
    }

    #[test]
    fn every_reference_in_a_text_is_found_once() {
        let text = "Read John 3:16, 17 and 1 Cor. 13:4-7, then Ps 23.";
        let found: Vec<(&str, String)> = all(text).map(|(at, passage)| (&text[at], passage.label())).collect();
        assert_eq!(found, [("John 3:16, 17", "John 3:16–17".to_string()), ("1 Cor. 13:4-7", "1 Corinthians 13:4–7".to_string()), ("Ps 23", "Psalm 23".to_string())]);
        assert_eq!(all("no references here").count(), 0);
    }

    #[test]
    fn a_reference_is_whole_only_when_it_is_all_of_the_text() {
        assert_eq!(whole(" John 14:12 ").map(|p| p.label()), Some("John 14:12".into()));
        assert_eq!(whole("Psalm 23").map(|p| p.label()), Some("Psalm 23".into()));
        assert_eq!(whole("loyalty John 14:12"), None);
        assert_eq!(whole("John 14:12 greater works"), None);
    }

    #[test]
    fn other_text_is_not_a_reference() {
        assert_eq!(found("he was happy about it"), "none");
        assert_eq!(found("John 99:1"), "none");
        assert_eq!(found("Johnson 3:16"), "none");
        assert_eq!(found("Mark my words"), "none");
        assert_eq!(found(""), "none");
    }
}