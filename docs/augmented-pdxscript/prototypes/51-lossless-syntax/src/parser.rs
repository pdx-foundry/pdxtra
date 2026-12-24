use crate::lex::{is_name, is_reference, is_trivia, lex};
use crate::syntax::{Diagnostic, Kind, Kind::*, Mode, Parse};
use rowan::GreenNodeBuilder;
use std::ops::Range;

const MAX_NESTING_DEPTH: usize = 1_000;

enum Head {
    Native,
    Marker,
    Cast,
}

fn entry_head(source: &str, mode: Mode) -> Option<Head> {
    let mut tokens = lex(source, mode).filter(|&(kind, _)| !is_trivia(kind));
    let (kind @ (Word | Quoted), key) = tokens.next()? else {
        return None;
    };
    let second = tokens.next()?;
    if second.0 == Operator {
        return Some(Head::Native);
    }

    if mode == Mode::Plain || kind != Word {
        return None;
    }

    match (second, tokens.next()?) {
        ((Word, registry), (Operator, "="))
            if key.len() > 1 && key.ends_with(':') && !key.ends_with("::") && is_name(registry) =>
        {
            Some(Head::Marker)
        }
        ((Word, "as"), (Word, scope))
            if is_name(scope)
                && tokens.next()? == (Operator, "=")
                && tokens.next()?.0 == LBrace =>
        {
            Some(Head::Cast)
        }
        _ => None,
    }
}

// One expression production is sufficient to exercise the boundary with native math.
fn product(source: &str) -> Option<(&str, &str)> {
    let (inner, tail) = source.strip_prefix('(')?.split_once(')')?;
    if !tail.is_empty() && !tail.starts_with([' ', '\r', '\n', '\t', '}', ';', '#']) {
        return None;
    }

    let (left, right) = inner.split_once('*')?;
    let left = left.trim_ascii();
    let right = right.trim_ascii();
    (is_reference(left) && is_reference(right)).then_some((left, right))
}

struct OpenBlock {
    anchor: Range<usize>,
    in_entry: bool,
}

struct Parser<'a> {
    source: &'a str,
    at: usize,
    mode: Mode,
    tree: GreenNodeBuilder<'static>,
    blocks: Vec<OpenBlock>,
    diagnostics: Vec<Diagnostic>,
}

pub fn parse_syntax(source: &str, mode: Mode) -> Parse {
    let mut parser = Parser {
        source,
        mode,
        at: 0,
        tree: GreenNodeBuilder::new(),
        blocks: Vec::new(),
        diagnostics: Vec::new(),
    };

    parser.tree.start_node(Root.into());
    if source.starts_with('\u{feff}') {
        parser.take(Bom, 3);
    }

    while let Some((kind, text)) = parser.peek() {
        match kind {
            k if is_trivia(k) => parser.take(k, text.len()),
            LBrace => parser.open_block(None),
            RBrace if !parser.blocks.is_empty() => parser.close_block(),
            RBrace => parser.error("stray-closing-brace", kind, text.len()),
            Word | Quoted if let Some(head) = entry_head(&source[parser.at..], mode) => {
                parser.entry(head, kind, text);
            }
            Word | Quoted | NativeMath => parser.value(kind, text),
            _ => parser.error("unexpected-token", kind, text.len()),
        }
    }

    while !parser.blocks.is_empty() {
        parser.close_block();
    }

    parser.tree.finish_node();
    Parse {
        green: parser.tree.finish(),
        diagnostics: parser.diagnostics,
    }
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<(Kind, &'a str)> {
        lex(&self.source[self.at..], self.mode).next()
    }

    // All leaves take consecutive slices of the original input, including bad tokens.
    fn take(&mut self, kind: Kind, len: usize) {
        let end = self.at + len;
        self.tree.token(kind.into(), &self.source[self.at..end]);
        self.at = end;
    }

    fn take_trivia(&mut self) {
        while let Some((kind, text)) = self.peek()
            && is_trivia(kind)
        {
            self.take(kind, text.len());
        }
    }

    fn error(&mut self, code: &'static str, kind: Kind, len: usize) {
        self.diagnostics.push(Diagnostic {
            code,
            range: self.at..self.at + len,
        });
        self.tree.start_node(Error.into());
        self.take(kind, len);
        self.tree.finish_node();
    }

    fn open_block(&mut self, key: Option<Range<usize>>) {
        if self.blocks.len() == MAX_NESTING_DEPTH {
            // The suffix includes any remaining closing braces. Do not report them as missing.
            self.error("nesting-limit", Unknown, self.source.len() - self.at);
            if key.is_some() {
                self.tree.finish_node();
            }
            while let Some(block) = self.blocks.pop() {
                self.finish_block(block);
            }
            return;
        }

        self.blocks.push(OpenBlock {
            in_entry: key.is_some(),
            anchor: key.unwrap_or(self.at..self.at + 1),
        });
        self.tree.start_node(Block.into());
        self.take(LBrace, 1);
    }

    fn close_block(&mut self) {
        let block = self.blocks.pop().unwrap();
        if self.at == self.source.len() {
            self.diagnostics.push(Diagnostic {
                code: "unclosed-at-eof",
                range: block.anchor.clone(),
            });
            self.tree.start_node(MissingRBrace.into());
            self.tree.finish_node();
        } else {
            self.take(RBrace, 1);
        }

        self.finish_block(block);
    }

    fn finish_block(&mut self, block: OpenBlock) {
        self.tree.finish_node();
        if block.in_entry {
            self.tree.finish_node();
        }
    }

    fn entry(&mut self, head: Head, kind: Kind, text: &str) {
        self.tree.start_node(Entry.into());
        self.tree.start_node(Key.into());
        let start = self.at;
        let key = if matches!(head, Head::Marker) {
            &text[..text.len() - 1]
        } else {
            text
        };
        self.scalar(kind, key);
        let anchor = start..self.at;
        self.tree.finish_node();

        self.annotation(head);
        self.take_trivia();
        let op = self.at;
        self.take(Operator, self.peek().expect("entry operator").1.len());

        // Only an immediate key/operator pair makes a native value impossible.
        // In `name = token: tier = 2`, `token:` already belongs to `name`.
        let rest = &self.source[self.at..];
        let ahead = lex(rest, self.mode).find(|&(kind, _)| !is_trivia(kind));
        match ahead {
            Some((LBrace, _)) => {
                self.take_trivia();
                self.open_block(Some(anchor));
                return;
            }
            Some((kind @ (Word | Quoted | NativeMath), text))
                if !matches!(entry_head(rest, self.mode), Some(Head::Native)) =>
            {
                self.take_trivia();
                self.value(kind, text);
            }
            _ => {
                self.diagnostics.push(Diagnostic {
                    code: "missing-value",
                    range: op..self.at,
                });
                self.tree.start_node(MissingValue.into());
                self.tree.finish_node();
            }
        }
        self.tree.finish_node();
    }

    fn annotation(&mut self, head: Head) {
        match head {
            Head::Native => return,
            Head::Marker => {
                self.tree.start_node(RegistryMarker.into());
                self.take(Colon, 1);
            }
            Head::Cast => {
                self.take_trivia();
                self.tree.start_node(ScopeCast.into());
                self.take(As, 2);
            }
        }

        self.take_trivia();
        self.take(Name, self.peek().expect("marker or cast name").1.len());
        self.tree.finish_node();
    }

    fn value(&mut self, kind: Kind, text: &str) {
        if self.mode == Mode::Augmented && is_reference(text) {
            self.reference(text);
        } else if self.mode == Mode::Augmented
            && let Some((left, right)) = product(&self.source[self.at..])
        {
            self.tree.start_node(ParenExpr.into());
            self.take(LParen, 1);
            self.take_trivia();
            self.tree.start_node(BinaryExpr.into());
            self.reference(left);
            self.take_trivia();
            self.take(Star, 1);
            self.take_trivia();
            self.reference(right);
            self.tree.finish_node();
            self.take_trivia();
            self.take(RParen, 1);
            self.tree.finish_node();
        } else {
            self.scalar(kind, text);
        }
    }

    fn scalar(&mut self, kind: Kind, text: &str) {
        let mut holes = text
            .match_indices("!{")
            .filter(|(at, _)| !text[..*at].ends_with('\\'))
            .peekable();
        if kind != Word || holes.peek().is_none() {
            self.tree.start_node(Scalar.into());
            self.take(kind, text.len());
            self.tree.finish_node();
            return;
        }

        self.tree.start_node(InterpolatedToken.into());
        let start = self.at;
        for (at, opener) in holes {
            if self.at < start + at {
                self.take(Word, start + at - self.at);
            }
            let (expr, _) = text[at + opener.len()..]
                .split_once('}')
                .expect("complete reference hole");
            self.tree.start_node(Interpolation.into());
            self.take(InterpStart, opener.len());
            self.reference(expr);
            self.take(RBrace, 1);
            self.tree.finish_node();
        }
        if self.at < start + text.len() {
            self.take(Word, start + text.len() - self.at);
        }
        self.tree.finish_node();
    }

    fn reference(&mut self, text: &str) {
        self.tree.start_node(Reference.into());
        self.take(Dollar, 1);
        let mut parts = text[1..].split('.');
        self.take(Name, parts.next().unwrap().len());
        for field in parts {
            self.tree.start_node(Field.into());
            self.take(Dot, 1);
            self.take(Name, field.len());
            self.tree.finish_node();
        }
        self.tree.finish_node();
    }
}
