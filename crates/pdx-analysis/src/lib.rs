//! Structured diagnostics shared by command-line and editor clients.
mod registry;
pub mod scope;
mod signature;
pub use registry::*;
pub use signature::{
    ArgumentCheck, CallableScript, NameAlternative, NamePart, NamePattern, NameRole, NameScope,
    NameTemplate, ParameterChecks, ParameterType, RegionTest, Required, ScriptArgumentChecks,
    ScriptDefaults, ScriptInferenceCoverage, ScriptNameTemplates, ScriptParameter, ScriptSignature,
    ScriptSignatures, ScriptVerificationCoverage, scalar_contents, script_substitutions,
};
mod localization;
mod suggestions;
mod suppression;
pub use localization::{Localization, LocalizationFile, LocalizationOutput, localization};
mod engine;
pub use engine::*;
pub use salsa::{DatabaseImpl as Database, Setter};
use std::ops::Range;
use std::path::{Path, PathBuf};

use pdxscript::ErrorKind;
use pdxscript::script::{Mode, Parse, Repair, parse_syntax};

macro_rules! diagnostic_codes {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Code { $($variant),+ }

        impl Code {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            fn from_name(name: &str) -> Option<Self> {
                match name {
                    $($name => Some(Self::$variant),)+
                    _ => None,
                }
            }

            /// Stable identifier used in fixtures and baselines.
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $name),+ }
            }
        }
    };
}

diagnostic_codes! {
    InvalidSuppression => "invalid-suppression",
    UnusedSuppression => "unused-suppression",
    DuplicateLocalizationKey => "duplicate-localization-key",
    LocalizationConflict => "conflicting-localization",
    IncompleteLocalization => "incomplete-localization",
    LocalizationMissingBom => "missing-localization-bom",
    LocalizationLanguageMismatch => "localization-language-mismatch",
    LocalizationBeforeHeader => "localization-before-header",
    LocalizationMalformedEntry => "malformed-localization-entry",
    LocalizationMultipleLanguages => "multiple-localization-languages",

    MissingClosingBrace => "missing-closing-brace",
    MissingValue => "missing-value",
    MissingName => "missing-name",
    MissingModule => "missing-module",
    DuplicateModule => "duplicate-module",
    CircularModule => "circular-module",
    OutputConflict => "output-conflict",
    ConflictingOutputName => "conflicting-output-name",
    DuplicateOutputName => "duplicate-output-name",
    NestedOutputName => "nested-output-name",
    InvalidOutputName => "invalid-output-name",
    OutsideBuild => "outside-build",
    MissingEntry => "missing-entry",
    InvalidRegistryMarker => "invalid-registry-marker",
    MissingRegistryMarker => "missing-registry-marker",
    MissingField => "missing-field",
    DuplicateField => "duplicate-field",
    ForbiddenField => "forbidden-field",
    UndeclaredParameter => "undeclared-parameter",
    UnusedParameter => "unused-parameter",
    UnsafeOptionalParameter => "unsafe-optional-parameter",
    ConflictingParameterDefault => "conflicting-parameter-default",
    HiddenParameterDefault => "hidden-parameter-default",
    ParameterConflict => "parameter-conflict",
    ConflictingInlineScript => "conflicting-inline-script",
    ConflictingSignatures => "conflicting-signatures",
    MissingArgument => "missing-argument",
    UnknownArgument => "unknown-argument",
    DuplicateArgument => "duplicate-argument",
    InvalidArgument => "invalid-argument",
    InvalidScopeCast => "invalid-scope-cast",
    RedundantScopeCast => "redundant-scope-cast",
    ScopeMismatch => "scope-mismatch",
    AmbiguousEventName => "ambiguous-event-name",
    EventScopeMismatch => "event-scope-mismatch",
    InvalidEventTarget => "invalid-event-target",
    DuplicateEventTarget => "duplicate-event-target",
    EventTargetScopeMismatch => "event-target-scope-mismatch",
    EventTargetOverwrite => "event-target-overwrite",
    UnknownField => "unknown-field",
    MissingTexture => "missing-texture",
    MissingFile => "missing-file",
    ConflictingAsset => "conflicting-asset",
    CircularSprite => "circular-sprite",
    ConflictingSprite => "conflicting-sprite",
    FlagKindMismatch => "flag-kind-mismatch",
    UnknownReference => "unknown-reference",
    UnknownKind => "unknown-kind",
    UnsupportedBuildForm => "unsupported-build-form",
    UnexpectedToken => "unexpected-token",
    UnterminatedString => "unterminated-string",
    InvalidValue => "invalid-value",
    InvalidOperator => "invalid-operator",
    InvalidToken => "invalid-token",
    Syntax => "syntax",
    NestingLimit => "nesting-limit",
    StrayClosingBrace => "stray-closing-brace",
    UnclosedAtEof => "unclosed-at-eof",
    OperatorLessEntry => "operator-less-entry",
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    pub(crate) fn at_most_warning(self) -> Self {
        match self {
            Self::Error => Self::Warning,
            lower => lower,
        }
    }
}

impl From<pdx_localization::Problem> for Code {
    fn from(problem: pdx_localization::Problem) -> Self {
        use pdx_localization::Problem;
        match problem {
            Problem::MissingBom => Self::LocalizationMissingBom,
            Problem::LanguageMismatch => Self::LocalizationLanguageMismatch,
            Problem::BeforeHeader => Self::LocalizationBeforeHeader,
            Problem::MalformedEntry => Self::LocalizationMalformedEntry,
            Problem::MultipleLanguages => Self::LocalizationMultipleLanguages,
        }
    }
}

/// Use symbolic names only. Never include parser messages or source excerpts.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize)]
pub enum Argument {
    ExpectedKind(String),
    ActualKind(String),
    SuggestedId(String),
    Id(String),
    SuggestedKind(String),
    FieldName(String),
    ExpectedForm(String),
    ScopeType(String),
    /// The found scope was asserted by the author at this use.
    ScopeCast(String),
    /// Input slot constrained by a script signature, such as ROOT or PREV.
    ScopeSlot(String),
    /// Source of a signature supplied without a local body.
    Library(String),
}

#[cfg_attr(
    feature = "vanilla-cache",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Location {
    pub path: PathBuf,
    /// Zero-based, half-open UTF-8 byte offsets in the original input, including any BOM.
    pub range: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Diagnostic {
    pub code: Code,
    pub severity: Severity,
    pub location: Location,
    pub arguments: Vec<Argument>,
    /// Rule that supplied the found scope for a scope mismatch, when known.
    pub scope_source: Option<pdx_rules::RuleSource>,
    pub related: Vec<Location>,
}

/// Byte offsets of physical lines, treating LF, CRLF and lone CR as line breaks.
pub fn line_starts(text: &str) -> Vec<usize> {
    let mut lines = vec![0];
    for (i, byte) in text.bytes().enumerate() {
        if byte == b'\n' || (byte == b'\r' && text.as_bytes().get(i + 1) != Some(&b'\n')) {
            lines.push(i + 1);
        }
    }
    lines
}

/// Parse plain script and report diagnostics. The path is a label only.
pub fn syntax_diagnostics(path: &Path, source: &str) -> Vec<Diagnostic> {
    tree_diagnostics(path, &parse_syntax(source, Mode::Plain))
}

/// Report diagnostics from an existing lossless parse in parser order.
pub fn tree_diagnostics(path: &Path, tree: &Parse<'_>) -> Vec<Diagnostic> {
    let diagnostic = |code, severity, range| Diagnostic {
        code,
        severity,
        location: Location {
            path: path.to_owned(),
            range,
        },
        arguments: Vec::new(),
        scope_source: None,
        related: Vec::new(),
    };

    use Severity::{Error, Warning};
    let mut diagnostics = Vec::new();
    for repair in tree.diagnostics() {
        let (code, severity) = match repair.kind {
            Repair::StrayClosingBrace => (Code::StrayClosingBrace, Warning),
            Repair::UnclosedAtEof => (Code::UnclosedAtEof, Warning),
            Repair::OperatorLessEntry => (Code::OperatorLessEntry, Warning),
            Repair::MissingClosingBrace => (Code::MissingClosingBrace, Warning),
            Repair::MissingValue => (Code::MissingValue, Error),
            Repair::MissingName => (Code::MissingName, Error),
            Repair::UnexpectedToken => (Code::UnexpectedToken, Error),
            Repair::UnterminatedString => (Code::UnterminatedString, Error),
            Repair::InvalidToken => (Code::InvalidToken, Error),
        };
        diagnostics.push(diagnostic(code, severity, repair.span.clone()));
    }

    // A recovered error also prevents projection. Report it only once.
    if diagnostics.is_empty()
        && let Some(error) = tree.error()
    {
        let code = match error.kind {
            ErrorKind::Syntax => Code::Syntax,
            ErrorKind::NestingLimit => Code::NestingLimit,
        };
        diagnostics.push(diagnostic(code, Error, error.span.start..error.span.end));
    }

    diagnostics
}

mod message;
pub use message::message;
