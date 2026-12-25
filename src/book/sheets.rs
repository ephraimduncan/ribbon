//! Which style sheets each page of a book gets: those that it links, and those that these import.

use super::html::{self, Styles, Token};
use crate::hash::FastMap;

/// Makes the name of a sheet from the file that names it and the address there.
type Join = fn(&str, &str) -> String;

/// The sheets that a page links in its head for a screen, in order. `base` knows the kind of the book.
pub fn linked(source: &str, path: &str, join: Join, base: &Styles) -> Vec<String> {
    // An XML page can also name a sheet in an instruction before its markup.
    let start = html::tokens(source).find_map(|token| if let Token::Tag(tag) = token { Some(tag.at) } else { None });
    let prolog = source[..start.unwrap_or(0)].replace("<?xml-stylesheet", "<link rel=\"stylesheet\"");
    let mut sheets = Vec::new();
    for token in html::tokens(&prolog).chain(html::tokens(source)) {
        let Token::Tag(tag) = token else { continue };
        let shown = || base.on_screen(&tag.attr("media").unwrap_or_default());
        match tag.name.as_ref() {
            "body" => break,
            "style" if shown() => sheets.extend(imports(tag.body, path, join, base)),
            "link" => {
                let rel = tag.attr("rel").unwrap_or_default().to_ascii_lowercase();
                // Adobe's page templates are linked as style sheets too, but they are XML.
                let css = tag.attr("type").is_none_or(|kind| kind.is_empty() || kind.to_ascii_lowercase().contains("css"));
                if css && shown() && rel.split_whitespace().any(|word| word == "stylesheet") && !rel.contains("alternate") {
                    sheets.extend(tag.attr("href").map(|href| join(path, &href)));
                }
            }
            _ => {}
        }
    }
    sheets
}

/// The rules of each list of sheets, on top of `base`. Most books have one list for all their pages.
pub fn styles<'a>(lists: impl Iterator<Item = &'a [String]>, join: Join, base: &Styles, mut read: impl FnMut(&str) -> Option<String>) -> FastMap<&'a [String], Styles> {
    let mut styles = FastMap::default();
    for list in lists {
        styles.entry(list).or_insert_with(|| {
            let (mut styles, mut seen) = (base.clone(), Vec::new());
            list.iter().for_each(|name| add(name, join, &mut read, &mut styles, &mut seen));
            styles
        });
    }
    styles
}

/// Adds the rules of a sheet to `styles`, after those of the sheets that it imports.
fn add(name: &str, join: Join, read: &mut impl FnMut(&str) -> Option<String>, styles: &mut Styles, seen: &mut Vec<String>) {
    if seen.iter().any(|known| known == name) {
        return;
    }
    seen.push(name.to_string());
    let Some(sheet) = read(name) else { return };
    imports(&sheet, name, join, styles).iter().for_each(|import| add(import, join, read, styles, seen));
    styles.parse_into(&sheet);
}

/// The sheets that the `@import` rules at the start of a sheet name for a screen.
fn imports(css: &str, path: &str, join: Join, base: &Styles) -> Vec<String> {
    let mut sheets = Vec::new();
    let mut rest = css.trim_start();
    loop {
        if let Some(comment) = rest.strip_prefix("/*") {
            rest = comment.split_once("*/").map_or("", |(_, after)| after).trim_start();
            continue;
        }
        let Some((rule, after)) = rest.split_once(';') else { return sheets };
        if let Some(import) = rule.strip_prefix("@import") {
            let import = import.trim_start();
            let import = import.strip_prefix("url(").unwrap_or(import).trim_start().trim_start_matches(['"', '\'']);
            let (href, media) = import.split_once(['"', '\'', ')']).unwrap_or((import, ""));
            if base.on_screen(media.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')'))) {
                sheets.push(join(path, href.trim_end()));
            }
        } else if !rule.starts_with("@charset") {
            return sheets;
        }
        rest = after.trim_start();
    }
}
