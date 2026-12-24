use rowan::{GreenNode, Language, SyntaxKind};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Plain,
    Augmented,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Script {}

macro_rules! kinds {
    ($($kind:ident),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(u16)]
        pub enum Kind { $($kind),+ }

        impl Language for Script {
            type Kind = Kind;

            fn kind_from_raw(raw: SyntaxKind) -> Kind {
                [$(Kind::$kind),+][usize::from(raw.0)]
            }

            fn kind_to_raw(kind: Kind) -> SyntaxKind {
                SyntaxKind(kind as u16)
            }
        }
    };
}

kinds! {
    // Nodes
    Root, Entry, Key, Block, Scalar, RegistryMarker, ScopeCast,
    InterpolatedToken, Interpolation, Reference, Field, ParenExpr, BinaryExpr,
    MissingValue, MissingRBrace, Error,
    // Tokens
    Bom, Whitespace, Comment, Semicolon, Word, Quoted, NativeMath, Operator,
    LBrace, RBrace, Colon, As, Name, InterpStart, Dollar, Dot, LParen, RParen, Star, Unknown,
}

impl From<Kind> for SyntaxKind {
    fn from(kind: Kind) -> Self {
        Script::kind_to_raw(kind)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: &'static str,
    pub range: Range<usize>,
}

pub struct Parse {
    pub green: GreenNode,
    pub diagnostics: Vec<Diagnostic>,
}

impl Parse {
    pub fn syntax(&self) -> rowan::SyntaxNode<Script> {
        rowan::SyntaxNode::new_root(self.green.clone())
    }
}
