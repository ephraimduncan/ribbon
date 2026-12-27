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
    Caps,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub range: Range<usize>,
    pub hyphen: bool,
}

pub struct Breaker<'a> {
    pub width: f32,
    pub indent: f32,
    pub skip: usize,
    pub measure: &'a mut dyn FnMut(&str, Face) -> f32,
    pub hyphenate: &'a mut dyn FnMut(&str, &mut Vec<usize>),
}

pub fn faces(text: &str, marks: &[Mark], caps: usize) -> Vec<(Range<usize>, Face)> {
    let len = text.len();
    if len == 0 {
        return vec![(0..0, Face::Regular)];
    }
    if marks.is_empty() {
        let caps = caps.min(len);
        if caps == 0 {
            return vec![(0..len, Face::Regular)];
        }
        if caps == len {
            return vec![(0..len, Face::Caps)];
        }
        return vec![(0..caps, Face::Caps), (caps..len, Face::Regular)];
    }
    let mut cuts: Vec<usize> = Vec::with_capacity(marks.len() * 2 + 3);
    cuts.push(0);
    if caps <= len {
        cuts.push(caps);
    }
    cuts.push(len);
    for m in marks {
        if m.range.start <= len {
            cuts.push(m.range.start);
        }
        if m.range.end <= len {
            cuts.push(m.range.end);
        }
    }
    cuts.sort_unstable();
    cuts.dedup();
    let face_at = |at: usize| {
        if at < caps {
            return Face::Caps;
        }
        let (mut italic, mut bold) = (false, false);
        for m in marks {
            if m.range.start <= at && at < m.range.end {
                italic |= m.italic;
                bold |= m.bold;
            }
        }
        match (italic, bold) {
            (true, true) => Face::BoldItalic,
            (true, false) => Face::Italic,
            (false, true) => Face::Bold,
            (false, false) => Face::Regular,
        }
    };
    let mut out: Vec<(Range<usize>, Face)> = Vec::with_capacity(cuts.len());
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
        let mut lines = Vec::with_capacity((text.len() / 56).max(1));
        let single_face = (faces.len() == 1).then(|| faces[0].1);
        let single_space = single_face.map(|f| (self.measure)(" ", f));
        let mut hyphen_width: Option<f32> = None;
        let mut cuts_buf: Vec<(usize, bool)> = Vec::new();
        let mut raw_cuts: Vec<usize> = Vec::new();
        let mut face_cursor = 0usize;

        let mut start = self.skip;
        let (mut used, mut end) = (0.0, start);
        let mut at = start;
        let bytes = text.as_bytes();
        while at < bytes.len() {
            let mut stop = at;
            while stop < bytes.len() && bytes[stop] != b' ' && bytes[stop] != b'\n' {
                stop += 1;
            }
            let hard = stop < bytes.len() && bytes[stop] == b'\n';
            let mut word = at..stop;
            let mut cached_whole: Option<f32> = None;
            loop {
                let limit = self.width - if lines.is_empty() { self.indent } else { 0.0 };
                let gap = if end > start {
                    if let (Some(sw), true) = (single_space, word.start == end + 1 && bytes[end] == b' ') {
                        sw
                    } else {
                        self.span_from(text, end..word.start, faces, single_face, &mut face_cursor)
                    }
                } else {
                    0.0
                };
                let whole = match cached_whole.take() {
                    Some(w) => w,
                    None => self.span_from(text, word.clone(), faces, single_face, &mut face_cursor),
                };
                if used + gap + whole <= limit {
                    used += gap + whole;
                    end = word.end;
                    break;
                }
                let room = limit - used - gap;
                let hw = *hyphen_width.get_or_insert_with(|| (self.measure)("-", Face::Regular));
                let word_str = &text[word.clone()];
                let can_split = end == start || room > hw || has_break_dash(word_str);
                let split = if can_split {
                    cuts_into(word_str, self.hyphenate, &mut raw_cuts, &mut cuts_buf);
                    if end == start && cuts_buf.is_empty() {
                        used += gap + whole;
                        end = word.end;
                        break;
                    }
                    self.pick_split(text, &word, faces, single_face, face_cursor, &cuts_buf, room, hw)
                } else {
                    None
                };
                match split {
                    Some((cut, hyphen)) => {
                        lines.push(Line { range: start..cut, hyphen });
                        word = cut..word.end;
                    }
                    None if end == start => {
                        used += gap + whole;
                        end = word.end;
                        break;
                    }
                    None => {
                        lines.push(Line { range: start..end, hyphen: false });
                        start = word.start;
                        if whole <= self.width {
                            used = whole;
                            end = word.end;
                            break;
                        }
                        (used, end) = (0.0, start);
                        cached_whole = Some(whole);
                        continue;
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

    fn span_from(&mut self, text: &str, range: Range<usize>, faces: &[(Range<usize>, Face)], single: Option<Face>, cursor: &mut usize) -> f32 {
        if let Some(face) = single {
            return (self.measure)(&text[range], face);
        }
        while *cursor < faces.len() && faces[*cursor].0.end <= range.start {
            *cursor += 1;
        }
        let mut total = 0.0;
        let mut i = *cursor;
        while i < faces.len() && faces[i].0.start < range.end {
            let (r, face) = &faces[i];
            total += (self.measure)(&text[r.start.max(range.start)..r.end.min(range.end)], *face);
            i += 1;
        }
        total
    }

    #[allow(clippy::too_many_arguments)]
    fn pick_split(
        &mut self,
        text: &str,
        word: &Range<usize>,
        faces: &[(Range<usize>, Face)],
        single: Option<Face>,
        cursor: usize,
        cuts: &[(usize, bool)],
        room: f32,
        hyphen_width: f32,
    ) -> Option<(usize, bool)> {
        for &(rel, hyphen) in cuts.iter().rev() {
            let cut = word.start + rel;
            let extra = if hyphen { hyphen_width } else { 0.0 };
            let mut c = cursor;
            if self.span_from(text, word.start..cut, faces, single, &mut c) + extra <= room {
                return Some((cut, hyphen));
            }
        }
        None
    }
}

/// A line can end after these marks inside a word, with no added hyphen.
const BREAKS: [char; 7] = ['-', '\u{2010}', '\u{2013}', '\u{2014}', '…', '?', '\u{200b}'];

#[inline]
pub(super) fn has_break_dash(word: &str) -> bool {
    let mut inner = word.chars();
    inner.next();
    inner.next_back();
    inner.as_str().contains(BREAKS)
}

pub(super) fn cuts_into(word: &str, hyphenate: &mut dyn FnMut(&str, &mut Vec<usize>), raw: &mut Vec<usize>, out: &mut Vec<(usize, bool)>) {
    out.clear();
    let mut run = 0;
    let mut begun = false;
    let mut letters = |from: usize, to: usize, out: &mut Vec<(usize, bool)>| {
        let slice = &word[from..to];
        if slice.len() >= 5 && (slice.is_ascii() || slice.chars().count() >= 5) {
            raw.clear();
            hyphenate(slice, raw);
            for &cut in raw.iter() {
                if cut > 0 && cut < slice.len() && slice.is_char_boundary(cut) {
                    out.push((from + cut, true));
                }
            }
        }
    };
    if word.is_ascii() {
        for (i, &b) in word.as_bytes().iter().enumerate() {
            begun |= b.is_ascii_alphanumeric();
            if b.is_ascii_alphabetic() {
                continue;
            }
            letters(run, i, out);
            run = i + 1;
            if matches!(b, b'-' | b'?') && can_cut(word, run, begun) {
                out.push((run, false));
            }
        }
        letters(run, word.len(), out);
        return;
    }
    for (i, c) in word.char_indices() {
        begun |= c.is_alphanumeric();
        if c.is_alphabetic() {
            continue;
        }
        letters(run, i, out);
        run = i + c.len_utf8();
        if BREAKS.contains(&c) && can_cut(word, run, begun) {
            out.push((run, false));
        }
    }
    letters(run, word.len(), out);
}

/// A line can end after a mark if a word comes before it and after it. A long row of one mark can break in the row.
fn can_cut(word: &str, at: usize, begun: bool) -> bool {
    let (before, rest) = word.split_at(at);
    let mut row = before.chars().rev();
    let mark = row.next();
    (begun && starts_line(rest)) || (rest.chars().next() == mark && row.take(3).filter(|c| Some(*c) == mark).count() == 3)
}

/// Text that starts with a closing mark stays with the text before it. A quote mark opens only if a word follows it.
fn starts_line(rest: &str) -> bool {
    rest.trim_start_matches(['(', '[', '{', '“', '”', '„', '‘', '’', '‚', '"', '\'', '«', '»', '‹', '›', '¿', '¡', '$', '£', '€', '#']).starts_with(char::is_alphanumeric)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str, width: f32, indent: f32) -> Vec<String> {
        let mut measure = |s: &str, _: Face| s.chars().count() as f32 * 10.0;
        let mut hyphenate = |word: &str, out: &mut Vec<usize>| {
            if word == "sentinels" {
                out.extend([3, 5]);
            }
        };
        let faces = faces(text, &[], 0);
        let mut breaker = Breaker { width, indent, skip: 0, measure: &mut measure, hyphenate: &mut hyphenate };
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
        assert_eq!(lines("I said—“go", 80.0, 0.0), ["I said—", "“go"]);
        assert_eq!(lines("so well…perhaps", 90.0, 0.0), ["so well…", "perhaps"]);
        assert_eq!(lines("a.b/search?query", 110.0, 0.0), ["a.b/search?", "query"]);
        assert_eq!(lines("year--1850", 60.0, 0.0), ["year--", "1850"]);
        assert_eq!(lines("---------- ab——————cd", 60.0, 0.0), ["------", "----", "ab————", "——cd"]);
    }

    #[test]
    fn a_closing_mark_stays_with_the_dash_before_it() {
        assert_eq!(lines("he is that—” she", 110.0, 0.0), ["he is", "that—” she"]);
        assert_eq!(lines("the (pre-)history", 100.0, 0.0), ["the", "(pre-)history"]);
        assert_eq!(lines("the (-5) one", 60.0, 0.0), ["the", "(-5)", "one"]);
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
        assert_eq!(faces("", &marks, 0), [(0..0, Face::Regular)]);
    }

    #[test]
    fn bad_hyphenation_cuts_still_terminate() {
        let mut measure = |s: &str, _: Face| s.chars().count() as f32 * 10.0;
        let mut bad_hyphenate = |word: &str, out: &mut Vec<usize>| out.extend([0, word.len(), word.len() + 5]);
        let f = faces("sentinels", &[], 0);
        let mut breaker = Breaker { width: 40.0, indent: 0.0, skip: 0, measure: &mut measure, hyphenate: &mut bad_hyphenate };
        assert_eq!(breaker.lines("sentinels", &f), [Line { range: 0..9, hyphen: false }]);
    }
}
