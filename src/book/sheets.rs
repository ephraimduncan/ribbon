//! Which style sheets each page of a book gets: those that it links, and those that these import.

use super::html::{self, Styles, Token};
use crate::hash::FastMap;

/// Makes the name of a sheet from the file that names it and the address there.
type Join = fn(&str, &str) -> String;

/// The sheets that a page links in its head, in order.
pub fn linked(source: &str, path: &str, join: Join) -> Vec<String> {
    // An XML page can also name a sheet in an instruction before its markup.
    let prolog = source.find("<html").map_or("", |at| &source[..at]).replace("<?xml-stylesheet", "<link rel=\"stylesheet\"");
    let mut sheets = Vec::new();
    for token in html::tokens(&prolog).chain(html::tokens(source)) {
        let Token::Tag(tag) = token else { continue };
        match tag.name.as_ref() {
            "body" => break,
            "style" => sheets.extend(imports(tag.body, path, join)),
            "link" => {
                let rel = tag.attr("rel").unwrap_or_default().to_ascii_lowercase();
                // Adobe's page templates are linked as style sheets too, but they are XML.
                let css = tag.attr("type").is_none_or(|kind| kind.is_empty() || kind.to_ascii_lowercase().contains("css"));
                if css && rel.split_whitespace().any(|word| word == "stylesheet") && !rel.contains("alternate") {
                    sheets.extend(tag.attr("href").map(|href| join(path, &href)));
                }
            }
            _ => {}
        }
    }
    sheets
}

/// The rules of each list of sheets. Most books have one list for all their pages.
pub fn styles<'a>(lists: impl Iterator<Item = &'a [String]>, join: Join, mut read: impl FnMut(&str) -> Option<String>) -> FastMap<&'a [String], Styles> {
    let mut styles = FastMap::default();
    for list in lists {
        styles.entry(list).or_insert_with(|| {
            let (mut css, mut seen) = (String::new(), Vec::new());
            list.iter().for_each(|name| add(name, join, &mut read, &mut css, &mut seen));
            Styles::parse(&css)
        });
    }
    styles
}

/// Adds the text of a sheet to `css`, after the sheets that it imports.
fn add(name: &str, join: Join, read: &mut impl FnMut(&str) -> Option<String>, css: &mut String, seen: &mut Vec<String>) {
    if seen.iter().any(|known| known == name) {
        return;
    }
    seen.push(name.to_string());
    let Some(sheet) = read(name) else { return };
    imports(&sheet, name, join).iter().for_each(|import| add(import, join, read, css, seen));
    css.push_str(&sheet);
    css.push('\n');
}

/// The sheets that the `@import` rules at the start of a sheet name.
fn imports(css: &str, path: &str, join: Join) -> Vec<String> {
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
            sheets.extend(import.split(['"', '\'', ')']).next().map(|href| join(path, href.trim_end())));
        } else if !rule.starts_with("@charset") {
            return sheets;
        }
        rest = after.trim_start();
    }
}
