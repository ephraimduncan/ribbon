//! Breaks a paragraph into lines, hyphenating where a word would leave a line too loose.
//!
//! Rune justifies text but does not hyphenate, so Ribbon picks the breaks itself and hands
//! Rune a string that can only wrap at those points: spaces inside a line become no-break
//! spaces, and a word split at a line's end gets a real hyphen.

use crate::book::Mark;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Face {
    Regular,
    Italic,
    Bold,
    BoldItalic,
    /// The small capitals that open a chapter.
    Caps,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// The line's text in the source, without the space or newline that ends it.
    pub range: Range<usize>,
    /// The line ends inside a word, so it shows a hyphen the source does not have.
    pub hyphen: bool,
}

pub struct Breaker<'a> {
    pub width: f32,
    pub indent: f32,
    /// The width of a piece of text set in a face.
    pub measure: &'a mut dyn FnMut(&str, Face) -> f32,
    /// Byte offsets inside a word where it may be split with a hyphen.
    pub hyphenate: &'a dyn Fn(&str) -> Vec<usize>,
}

/// The face of each byte range of `text`, in order and without gaps.
pub fn faces(text: &str, marks: &[Mark], caps: usize) -> Vec<(Range<usize>, Face)> {
    let mut cuts: Vec<usize> = marks.iter().flat_map(|m| [m.range.start, m.range.end]).chain([0, caps, text.len()]).filter(|c| *c <= text.len()).collect();
    cuts.sort_unstable();
    cuts.dedup();
    let face_at = |at: usize| {
        if at < caps {
            return Face::Caps;
        }
        let (italic, bold) = marks.iter().filter(|m| m.range.contains(&at)).fold((false, false), |(i, b), m| (i || m.italic, b || m.bold));
        match (italic, bold) {
            (true, true) => Face::BoldItalic,
            (true, false) => Face::Italic,
            (false, true) => Face::Bold,
            (false, false) => Face::Regular,
        }
    };
    let mut out: Vec<(Range<usize>, Face)> = Vec::new();
    for pair in cuts.windows(2) {
        let face = face_at(pair[0]);
        match out.last_mut() {
            Some((range, last)) if *last == face => range.end = pair[1],
            _ => out.push((pair[0]..pair[1], face)),
        }
    }
    out
}

impl Breaker<'_> {
    pub fn lines(&mut self, text: &str, faces: &[(Range<usize>, Face)]) -> Vec<Line> {
        let mut lines = Vec::new();
        let mut start = 0;
        // Width of the line so far, and where its last word ends.
        let (mut used, mut end) = (0.0, 0);
        let mut at = 0;
        while at < text.len() {
            let rest = &text[at..];
            let stop = rest.find([' ', '\n']).map_or(text.len(), |i| at + i);
            let hard = text[stop..].starts_with('\n');
            let mut word = at..stop;
            loop {
                let limit = self.width - if lines.is_empty() { self.indent } else { 0.0 };
                let gap = if end > start { self.span(text, end..word.start, faces) } else { 0.0 };
                let whole = self.span(text, word.clone(), faces);
                if used + gap + whole <= limit || (end == start && !self.splits(text, &word)) {
                    used += gap + whole;
                    end = word.end;
                    break;
                }
                let room = limit - used - gap;
                match self.split(text, &word, faces, room) {
                    Some((cut, hyphen)) => {
                        lines.push(Line { range: start..cut, hyphen });
                        word = cut..word.end;
                    }
                    None => {
                        lines.push(Line { range: start..end, hyphen: false });
                    }
                }
                start = word.start;
                (used, end) = (0.0, start);
            }
            at = (stop + 1).min(text.len());
            if hard {
                lines.push(Line { range: start..end, hyphen: false });
                start = at;
                (used, end) = (0.0, start);
            }
        }
        if end > start || lines.is_empty() {
            lines.push(Line { range: start..end.max(start), hyphen: false });
        }
        lines
    }

    fn span(&mut self, text: &str, range: Range<usize>, faces: &[(Range<usize>, Face)]) -> f32 {
        faces
            .iter()
            .filter(|(r, _)| r.start < range.end && range.start < r.end)
            .map(|(r, face)| (self.measure)(&text[r.start.max(range.start)..r.end.min(range.end)], *face))
            .sum()
    }

    fn splits(&self, text: &str, word: &Range<usize>) -> bool {
        !cuts(&text[word.clone()], self.hyphenate).is_empty()
    }

    /// The latest point in `word` that still fits in `room`, and whether it needs a hyphen.
    fn split(&mut self, text: &str, word: &Range<usize>, faces: &[(Range<usize>, Face)], room: f32) -> Option<(usize, bool)> {
        let hyphen_width = (self.measure)("-", Face::Regular);
        cuts(&text[word.clone()], self.hyphenate).into_iter().rev().map(|(cut, hyphen)| (word.start + cut, hyphen)).find(|(cut, hyphen)| {
            let extra = if *hyphen { hyphen_width } else { 0.0 };
            self.span(text, word.start..*cut, faces) + extra <= room
        })
    }
}

/// Where a word may break: after a hyphen or dash it already has, and at its syllables.
fn cuts(word: &str, hyphenate: &dyn Fn(&str) -> Vec<usize>) -> Vec<(usize, bool)> {
    let mut out = Vec::new();
    let mut run = 0;
    let letters = |from: usize, to: usize, out: &mut Vec<(usize, bool)>| {
        if word[from..to].chars().count() >= 5 {
            out.extend(hyphenate(&word[from..to]).into_iter().map(|cut| (from + cut, true)));
        }
    };
    for (i, c) in word.char_indices() {
        if c.is_alphabetic() {
            continue;
        }
        letters(run, i, &mut out);
        run = i + c.len_utf8();
        if matches!(c, '-' | '\u{2010}' | '\u{2013}' | '\u{2014}') && i > 0 && run < word.len() {
            out.push((run, false));
        }
    }
    letters(run, word.len(), &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every character is ten wide, so widths count characters.
    fn lines(text: &str, width: f32, indent: f32) -> Vec<String> {
        let mut measure = |s: &str, _: Face| s.chars().count() as f32 * 10.0;
        let hyphenate = |word: &str| if word == "sentinels" { vec![3, 5] } else { Vec::new() };
        let faces = faces(text, &[], 0);
        let mut breaker = Breaker { width, indent, measure: &mut measure, hyphenate: &hyphenate };
        breaker.lines(text, &faces).into_iter().map(|l| format!("{}{}", &text[l.range], if l.hyphen { "-" } else { "" })).collect()
    }

    #[test]
    fn fills_each_line_and_hyphenates_the_word_that_will_not_fit() {
        assert_eq!(lines("like silent sentinels all around", 160.0, 0.0), ["like silent sen-", "tinels all", "around"]);
        assert_eq!(lines("like silent sentinels all around", 180.0, 0.0), ["like silent senti-", "nels all around"]);
        assert_eq!(lines("like silent sentinels", 210.0, 0.0), ["like silent sentinels"]);
    }

    #[test]
    fn the_first_line_is_shorter_by_the_indent() {
        assert_eq!(lines("one two three four", 130.0, 0.0), ["one two three", "four"]);
        assert_eq!(lines("one two three four", 130.0, 30.0), ["one two", "three four"]);
    }

    #[test]
    fn breaks_after_a_dash_without_adding_a_hyphen() {
        assert_eq!(lines("the water-gazers there", 100.0, 0.0), ["the water-", "gazers", "there"]);
        assert_eq!(lines("you see?—Posted", 100.0, 0.0), ["you see?—", "Posted"]);
    }

    #[test]
    fn a_newline_ends_a_line_and_a_long_word_stands_alone() {
        assert_eq!(lines("I\nThe Nellie", 200.0, 0.0), ["I", "The Nellie"]);
        assert_eq!(lines("a incomprehensibilities b", 100.0, 0.0), ["a", "incomprehensibilities", "b"]);
        assert_eq!(lines("", 100.0, 0.0), [""]);
    }

    #[test]
    fn faces_follow_marks_and_the_opening_capitals() {
        let marks = [Mark { range: 8..12, italic: true, bold: false }];
        let got = faces("Call me Ishmael.", &marks, 4);
        assert_eq!(got, [(0..4, Face::Caps), (4..8, Face::Regular), (8..12, Face::Italic), (12..16, Face::Regular)]);
    }
}
