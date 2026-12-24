use crate::syntax::{Kind, Kind::*, Mode};

pub fn is_trivia(kind: Kind) -> bool {
    matches!(kind, Whitespace | Comment | Semicolon)
}

pub fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn is_reference(text: &str) -> bool {
    text.strip_prefix('$')
        .is_some_and(|path| path.split('.').all(is_name))
}

// Keep a word with !{$name} parts together until we know whether it is a key or a value.
fn word_len(mut text: &str, mode: Mode) -> usize {
    let start = text.len();
    loop {
        let end = text
            .find([
                ' ', '\t', '\n', '\r', '\x0b', '\x0c', ';', '#', '"', '{', '}', '[', ']', '=', '<',
                '>', '!',
            ])
            .unwrap_or(text.len());
        text = &text[end..];
        if mode == Mode::Augmented
            && let Some((expr, tail)) = text.strip_prefix("!{").and_then(|s| s.split_once('}'))
            && is_reference(expr)
        {
            text = tail;
        } else {
            return start - text.len();
        }
    }
}

fn quoted_len(text: &str) -> usize {
    let mut chars = text.char_indices().skip(1);
    while let Some((at, ch)) = chars.next() {
        match ch {
            '"' => return at + 1,
            '\\' => {
                chars.next();
            }
            _ => {}
        }
    }

    text.len()
}

pub fn lex(mut source: &str, mode: Mode) -> impl Iterator<Item = (Kind, &str)> {
    std::iter::from_fn(move || {
        let first = source.chars().next()?;
        let (kind, len) = match first {
            ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c' => {
                let len = source.find(|ch: char| !ch.is_ascii_whitespace() && ch != '\x0b');
                (Whitespace, len.unwrap_or(source.len()))
            }
            '#' => (Comment, source.find(['\r', '\n']).unwrap_or(source.len())),
            ';' => (Semicolon, 1),
            '"' => (Quoted, quoted_len(source)),
            '@' if source.starts_with("@[") || source.starts_with(r"@\[") => (
                NativeMath,
                source.find(']').map_or(source.len(), |at| at + 1),
            ),
            '{' => (LBrace, 1),
            '}' => (RBrace, 1),
            '!' | '<' | '>' if source.as_bytes().get(1) == Some(&b'=') => (Operator, 2),
            '=' | '<' | '>' => (Operator, 1),
            _ => match word_len(source, mode) {
                0 => (Unknown, first.len_utf8()),
                len => (Word, len),
            },
        };
        let (text, rest) = source.split_at(len);
        source = rest;
        Some((kind, text))
    })
}
