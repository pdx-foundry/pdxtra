//! Line-oriented Stellaris localization. Ranges are half-open UTF-8 byte
//! offsets in the original file, including its byte-order mark.
#[cfg(feature = "vanilla-cache")]
use serde::{Deserialize, Serialize};
use std::{ops::Range, path::Path};

/// Whether a project-relative path supplies localization.
pub fn is_localization(path: &Path) -> bool {
    path.starts_with("localisation") && path.extension().is_some_and(|ext| ext == "yml")
}

/// Lookup layer selected by the file path.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
pub enum Layer {
    Ordinary,
    Replacement,
}

/// A key in a section selected by the filename.
#[derive(Debug)]
pub struct Key<'a> {
    pub name: &'a str,
    pub range: Range<usize>,
    pub language: &'a str,
    pub layer: Layer,
}

/// A usable translation. Compare text directly, independent of version.
#[derive(Debug)]
pub struct Entry<'a> {
    pub key: Key<'a>,
    /// Unmodified contents between the outer quotes.
    pub text: &'a str,
    pub text_range: Range<usize>,
}

impl<'a> Entry<'a> {
    /// From the key through the closing quote, excluding trailing comments.
    pub fn range(&self) -> Range<usize> {
        self.key.range.start..self.text_range.end + 1
    }

    /// Names and source ranges inside simple dollar-delimited references.
    pub fn references(&self) -> impl Iterator<Item = (&'a str, Range<usize>)> + '_ {
        references(self.text, self.text_range.start)
    }
}

/// Whether the whole key can appear between dollar signs as a simple
/// substitution, without introducing formatting or another reference.
pub fn is_reference_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

/// Find simple dollar-delimited substitutions in localization text, with
/// source ranges measured from the first byte of the surrounding file.
pub fn references(text: &str, offset: usize) -> impl Iterator<Item = (&str, Range<usize>)> {
    let mut rest = text;
    std::iter::from_fn(move || {
        loop {
            let (_, tail) = rest.split_once('$')?;
            let (name, after) = tail.split_once('$')?;
            let key = name.split_once('|').map_or(name, |(key, _)| key);
            if !is_reference_key(key) || name.contains(char::is_whitespace) {
                rest = tail;
                continue;
            }
            rest = after;
            let start = offset + text.len() - tail.len();
            return Some((name, start..start + name.len()));
        }
    })
}

/// Source-independent diagnostic kinds. Only multiple languages is a warning.
#[derive(Debug, PartialEq, Eq, Copy, Clone)]
pub enum Problem {
    MissingBom,
    LanguageMismatch,
    BeforeHeader,
    MalformedEntry,
    MultipleLanguages,
}

/// Results borrow the original source. Mismatched sections supply no keys.
#[derive(Default, Debug)]
pub struct Localization<'a> {
    pub entries: Vec<Entry<'a>>,
    /// Named malformed entries in matching sections, without usable text.
    pub incomplete: Vec<Key<'a>>,
    pub diagnostics: Vec<(Problem, Range<usize>)>,
}

fn space(s: &str) -> &str {
    s.trim_start_matches([' ', '\t'])
}

fn comment_or_empty(s: &str) -> bool {
    s.is_empty() || s.starts_with('#')
}

fn quoted(value: &str) -> Option<&str> {
    let value = space(value.trim_start_matches(|c: char| c.is_ascii_digit()));
    let text = value.strip_prefix('"')?;
    // Quotes inside the value are literal. Ignore quotes in a trailing comment.
    for (i, _) in text.match_indices('"') {
        let slashes = text[..i].bytes().rev().take_while(|&b| b == b'\\').count();
        if slashes % 2 == 0 && comment_or_empty(space(&text[i + 1..])) {
            return Some(&text[..i]);
        }
    }
    None
}

/// Stellaris 4.6.1 language markers from localisation/languages.yml.
pub const LANGUAGES: &[&str] = &[
    "l_english",
    "l_french",
    "l_german",
    "l_spanish",
    "l_polish",
    "l_braz_por",
    "l_russian",
    "l_simp_chinese",
    "l_japanese",
    "l_korean",
];

fn has_marker(filename: &str, language: &str) -> bool {
    LANGUAGES.contains(&language)
        && filename
            .match_indices(language)
            .any(|(i, _)| !filename[i + language.len()..].starts_with(char::is_alphanumeric))
}

/// Lookup layer of a project-relative localization path.
pub fn layer(path: &Path) -> Layer {
    if path.starts_with("localisation/replace") {
        Layer::Replacement
    } else {
        Layer::Ordinary
    }
}

/// Read a project-relative file, recovering at each physical line boundary.
pub fn read<'a>(path: &Path, source: &'a str) -> Localization<'a> {
    let mut result = Localization::default();
    let body = source.strip_prefix('\u{feff}').unwrap_or_else(|| {
        result.diagnostics.push((Problem::MissingBom, 0..0));
        source
    });
    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let layer = layer(path);
    let mut section = None;
    let mut warned = false;
    for raw in body.split(['\r', '\n']) {
        let line = space(raw);
        if comment_or_empty(line) {
            continue;
        }
        let start = source.substr_range(line).unwrap().start;
        let name = line.split([' ', '\t', ':', '"', '#']).next().unwrap();
        let value = space(&line[name.len()..]).strip_prefix(':').map(space);
        let range = start..start + name.len();
        if name.starts_with("l_") && name.len() > 2 && value.is_some_and(comment_or_empty) {
            let header = start..start + line.find(':').unwrap() + 1;
            if !warned && section.is_some_and(|(previous, _)| previous != name) {
                result
                    .diagnostics
                    .push((Problem::MultipleLanguages, header.clone()));
                warned = true;
            }
            let matches = has_marker(filename, name);
            if !matches {
                result.diagnostics.push((Problem::LanguageMismatch, header));
            }
            section = Some((name, matches));
            continue;
        }
        let Some((language, matches)) = section else {
            result.diagnostics.push((Problem::BeforeHeader, range));
            continue;
        };
        let key = Key {
            name,
            range,
            language,
            layer,
        };
        if let Some(text) = value.and_then(quoted).filter(|_| !name.is_empty()) {
            if matches {
                result.entries.push(Entry {
                    key,
                    text,
                    text_range: source.substr_range(text).unwrap().into(),
                });
            }
        } else {
            result
                .diagnostics
                .push((Problem::MalformedEntry, start..start + line.len()));
            if matches && !name.is_empty() {
                result.incomplete.push(key);
            }
        }
    }
    result
}
