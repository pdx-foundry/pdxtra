//! The script parser preserves a whole native math token. Offsets in its body
//! are UTF-8 byte offsets in the expanded file.
use super::{Resolved, VariableForm};
use std::ops::Range;

#[derive(Clone, Copy)]
enum Number {
    Known(f64),
    Integer,
    Unknown,
    Deferred,
    Invalid,
}

impl Number {
    fn parse(text: &str) -> Self {
        match text.parse::<f64>() {
            Ok(n) if n.is_finite() => Self::Known(n),
            _ => Self::Invalid,
        }
    }

    fn integral(self) -> bool {
        matches!(self, Self::Integer) || matches!(self, Self::Known(n) if n.fract() == 0.0)
    }

    fn unary(self, op: impl FnOnce(f64) -> f64) -> Self {
        match self {
            Self::Known(n) => Self::Known(op(n)),
            _ => self,
        }
    }

    fn binary(self, op: char, rhs: Self) -> Self {
        use Number::*;
        if matches!(op, '/' | '%') && matches!(rhs, Known(0.0)) {
            return Invalid;
        }
        match (self, rhs) {
            (Invalid, _) | (_, Invalid) => Invalid,
            (Deferred, _) | (_, Deferred) => Deferred,
            (Known(a), Known(b)) => {
                let result = match op {
                    '+' => a + b,
                    '-' => a - b,
                    '*' => a * b,
                    '/' => a / b,
                    '%' => a % b,
                    _ => unreachable!(),
                };
                if result.is_finite() {
                    Known(result)
                } else {
                    Invalid
                }
            }
            _ if op != '/' && self.integral() && rhs.integral() => Integer,
            _ => Unknown,
        }
    }
}

#[derive(Clone, Copy)]
enum Token {
    Operand(Number),
    Symbol(char),
}

pub(super) fn evaluate(
    body: &str,
    start: usize,
    mut lookup: impl FnMut(&str, Range<usize>) -> Resolved,
) -> Resolved {
    // A nested math argument ends the parser's token at the inner bracket.
    // The syntax diagnostic already covers the incomplete expression (PDX-111).
    if body.contains("@[") || body.contains(r"@\[") {
        return Resolved::Deferred;
    }
    // Resolve every name before evaluating. An arithmetic error must not hide
    // later uses from diagnostics, library counts or mutation collection.
    let tokens = tokenize(body, start, &mut lookup);
    let mut rest = tokens.as_slice();
    let value = expression(&mut rest, 0, 0);
    if !rest.is_empty() {
        return Resolved::Invalid;
    }
    match value {
        Some(Number::Known(n)) => Resolved::Literal(n.to_string()),
        Some(Number::Integer) => Resolved::Form(VariableForm::Int),
        Some(Number::Unknown) => Resolved::Number,
        Some(Number::Deferred) => Resolved::Deferred,
        Some(Number::Invalid) | None => Resolved::Invalid,
    }
}

fn tokenize(
    mut rest: &str,
    start: usize,
    lookup: &mut impl FnMut(&str, Range<usize>) -> Resolved,
) -> Vec<Token> {
    let end = start + rest.len();
    let mut tokens = Vec::new();
    while let Some(ch) = rest.chars().next() {
        if ch.is_whitespace() {
            rest = rest.trim_start();
            continue;
        }
        let raw = rest;
        while let Some(ch) = rest.chars().next() {
            if ch == '$' {
                // A parameter can supply part of a name or contain a default like $MULT|1$.
                let after = &rest[1..];
                let Some(close) = after.find('$') else { break };
                rest = &after[close + 1..];
            } else if ch.is_alphanumeric() || matches!(ch, '_' | '.' | '@') {
                rest = &rest[ch.len_utf8()..];
            } else {
                break;
            }
        }
        if raw.len() == rest.len() {
            tokens.push(Token::Symbol(ch));
            rest = &rest[ch.len_utf8()..];
        } else {
            let atom = &raw[..raw.len() - rest.len()];
            tokens.push(Token::Operand(operand(atom, end - rest.len(), lookup)));
        }
    }
    tokens
}

fn operand(
    atom: &str,
    end: usize,
    lookup: &mut impl FnMut(&str, Range<usize>) -> Resolved,
) -> Number {
    if atom.contains('$') {
        return Number::Unknown;
    }
    if atom.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
        return Number::parse(atom);
    }
    let name = atom.strip_prefix('@').unwrap_or(atom);
    if name.is_empty() {
        return Number::Invalid;
    }
    let span = end - name.len()..end;
    // An inline argument can supply the suffix of a name, e.g. tier$N$
    // with N = @level. Keep the written span even when the length changes.
    let value = if let Some((prefix, suffix)) = name.split_once('@') {
        if suffix.is_empty() || suffix.contains('@') {
            return Number::Invalid;
        }
        match lookup(suffix, end - suffix.len()..end) {
            Resolved::Literal(text) => lookup(&format!("{prefix}{text}"), span),
            _ => Resolved::Deferred,
        }
    } else {
        lookup(name, span)
    };
    match value {
        Resolved::Literal(text) => Number::parse(&text),
        Resolved::Form(VariableForm::Int) => Number::Integer,
        Resolved::Form(VariableForm::Float) | Resolved::Number => Number::Unknown,
        Resolved::Deferred => Number::Deferred,
        Resolved::Form(VariableForm::Other) | Resolved::Invalid => Number::Invalid,
    }
}

fn expression(rest: &mut &[Token], min_priority: u8, depth: usize) -> Option<Number> {
    use Token::*;
    if depth >= 128 {
        return None;
    }
    let mut left = match rest.split_off_first()? {
        Operand(value) => *value,
        Symbol('+') => expression(rest, 3, depth + 1)?,
        Symbol('-') => expression(rest, 3, depth + 1)?.unary(|n| -n),
        Symbol(open @ ('(' | '|')) => {
            let value = expression(rest, 0, depth + 1)?;
            match (open, rest.split_off_first()?) {
                ('(', Symbol(')')) => value,
                ('|', Symbol('|')) => value.unary(f64::abs),
                _ => return None,
            }
        }
        _ => return None,
    };
    while let Some(&Symbol(op)) = rest.first() {
        let priority = match op {
            '+' | '-' => 1,
            '*' | '/' | '%' => 2,
            _ => break,
        };
        if priority < min_priority {
            break;
        }
        *rest = &rest[1..];
        let right = expression(rest, priority + 1, depth + 1)?;
        left = left.binary(op, right);
    }
    Some(left)
}
