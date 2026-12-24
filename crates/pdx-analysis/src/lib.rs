//! Structured diagnostics shared by command-line and editor clients.
use std::ops::Range;
use std::path::{Path, PathBuf};

use pdxscript::ErrorKind;
use pdxscript::script::{Repair, parse_tape};

macro_rules! diagnostic_codes {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Code { $($variant),+ }

        impl Code {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            /// Stable identifier used in fixtures and baselines.
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $name),+ }
            }
        }
    };
}

diagnostic_codes! {
    Syntax => "syntax",
    NestingLimit => "nesting-limit",
    StrayClosingBrace => "stray-closing-brace",
    UnclosedAtEof => "unclosed-at-eof",
    OperatorLessEntry => "operator-less-entry",
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// Use symbolic names only. Never include parser messages or source excerpts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Argument {
    Id(String),
    FieldName(String),
    ScopeType(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    pub path: PathBuf,
    /// Zero-based, half-open UTF-8 byte offsets in the original input, including any BOM.
    pub range: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: Code,
    pub severity: Severity,
    pub location: Location,
    pub arguments: Vec<Argument>,
    pub related: Vec<Location>,
}

/// Reports repairs in parser order or a single fatal error. The path is a label only.
pub fn syntax_diagnostics(path: &Path, source: &str) -> Vec<Diagnostic> {
    let diagnostic = |code, severity, range| Diagnostic {
        code,
        severity,
        location: Location {
            path: path.to_owned(),
            range,
        },
        arguments: Vec::new(),
        related: Vec::new(),
    };

    match parse_tape(source, &path.to_string_lossy()) {
        Ok(tape) => tape
            .diagnostics()
            .iter()
            .map(|repair| {
                let code = match repair.kind {
                    Repair::StrayClosingBrace => Code::StrayClosingBrace,
                    Repair::UnclosedAtEof => Code::UnclosedAtEof,
                    Repair::OperatorLessEntry => Code::OperatorLessEntry,
                };

                diagnostic(code, Severity::Warning, repair.span.clone())
            })
            .collect(),
        Err(error) => {
            let code = match error.kind {
                ErrorKind::Syntax => Code::Syntax,
                ErrorKind::NestingLimit => Code::NestingLimit,
            };

            vec![diagnostic(
                code,
                Severity::Error,
                error.span.start..error.span.end,
            )]
        }
    }
}
