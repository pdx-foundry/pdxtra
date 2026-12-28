use pdx_analysis::{Argument, Code, Diagnostic, Location, Severity};
use serde_json::{Value, json};
use std::{path::Path, process::ExitCode};

pub struct Report {
    json: bool,
    diagnostics: Vec<Value>,
    reduced: bool,
    game: Option<Value>,
}

impl Report {
    pub fn new(json: bool) -> Self {
        Self {
            json,
            diagnostics: Vec::new(),
            reduced: false,
            game: None,
        }
    }

    pub fn info(&mut self, code: &str, message: String) {
        if self.json {
            self.diagnostics
                .push(json!({"code": code, "severity": "info", "message": message}));
        } else {
            println!("{message}");
        }
    }

    pub fn error(&mut self, code: &str, message: String) {
        if self.json {
            self.diagnostics
                .push(json!({"code": code, "severity": "error", "message": message}));
        } else {
            eprintln!("error[{code}]: {message}");
        }
    }

    pub fn config_diagnostic(&mut self, root: &Path, error: pdx_project::ConfigDiagnostic) {
        let pdx_project::ConfigDiagnostic {
            code,
            warning,
            path,
            range,
            line,
            message,
        } = error;
        let severity = if warning { "warning" } else { "error" };
        let path = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .display()
            .to_string();
        if self.json {
            self.diagnostics.push(json!({"code":code,"severity":severity,"path":path,"line":line,"range":range,"message":message,"related":[]}));
        } else {
            eprintln!("{path}:{line}: {severity}[{code}]: {message}");
        }
    }

    pub fn missing_game(&mut self, error: std::io::Error) {
        self.reduced = true;
        self.warning(
            "reduced-checks",
            format!("{error} Skipped dependency analysis and reference checks."),
        );
    }

    pub fn reduced(&mut self) {
        self.reduced = true;
        self.warning("reduced-checks", "Reduced checks. Skipped reference checks, calls into vanilla and expansion of vanilla inline scripts.".into());
    }

    pub fn game(&mut self, game: &pdx_project::Installation, elapsed: std::time::Duration) {
        let seconds = elapsed.as_secs_f64();
        if self.json {
            self.game = Some(json!({
                "version": game.version, "checksum": game.checksum, "analysis_seconds": seconds,
            }));
        } else {
            eprintln!("Stellaris {} | analysis {seconds:.3}s", game.label);
        }
    }

    pub fn warning(&mut self, code: &str, message: String) {
        if self.json {
            self.diagnostics
                .push(json!({"code":code,"severity":"warning","message":message}));
        } else {
            eprintln!("warning[{code}]: {message}");
        }
    }

    pub fn diagnostic(&mut self, root: &Path, d: &Diagnostic) {
        let code = d.code.as_str();
        let severity = match d.severity {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Error => "error",
        };
        let message = message(d);
        let location = |loc: &Location| {
            loc.path
                .strip_prefix(root)
                .unwrap_or(&loc.path)
                .display()
                .to_string()
        };
        let path = location(&d.location);
        let range = &d.location.range;
        if self.json {
            let mut related: Vec<_> = d
                .related
                .iter()
                .map(|loc| json!({"path": location(loc), "range": loc.range}))
                .collect();
            if let Some(source) = &d.scope_source {
                related.push(json!({"path": source.file.as_ref(), "line": source.line, "message": "Scope supplied by this rule."}));
            }
            self.diagnostics.push(json!({ "code": code, "severity": severity, "message": message, "path": path, "range": range, "related": related }));
        } else {
            eprintln!("{path}:{range:?}: {severity}[{code}]: {message}");
            if let Some(source) = &d.scope_source {
                eprintln!("  note: scope supplied by {}:{}", source.file, source.line);
            }
            for loc in &d.related {
                eprintln!("  related: {}:{:?}", location(loc), loc.range);
            }
        }
    }

    pub fn finish(self, status: u8) -> ExitCode {
        if self.json {
            println!(
                "{}",
                json!({
                    "compiler_version": env!("CARGO_PKG_VERSION"),
                    "complete": !matches!(status, 2 | 3),
                    "game": self.game,
                    "reduced": self.reduced,
                    "diagnostics": self.diagnostics,
                })
            );
        }
        ExitCode::from(status)
    }
}

fn message(d: &Diagnostic) -> String {
    use Code::*;
    let (arguments, source) = match d.arguments.as_slice() {
        [args @ .., Argument::Library(name)] => (args, format!(" from {name}")),
        args => (args, String::new()),
    };
    match d.code {
        LocalizationConflict => {
            "Different translations for the same key, language and layer.".into()
        }
        IncompleteLocalization => "The library translation is incomplete.".into(),
        LocalizationMissingBom => "Add a UTF-8 byte-order mark at the start of the file.".into(),
        LocalizationLanguageMismatch => {
            "Move this section to a file with its language marker in the filename.".into()
        }
        LocalizationBeforeHeader => "Add a language header before this entry.".into(),
        LocalizationMalformedEntry => {
            "Expected a key, colon, optional decimal version and quoted text.".into()
        }
        LocalizationMultipleLanguages => "Use a separate file for each language.".into(),

        MissingRegistryMarker => {
            "Add a registry marker after the name, for example ': technology'.".into()
        }
        MissingTexture | MissingFile | CircularSprite | ConflictingSprite | ConflictingAsset => {
            let chain = arguments
                .iter()
                .filter_map(|arg| match arg {
                    Argument::Id(id) => Some(id.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(" -> ");
            match d.code {
                MissingTexture => format!("Missing texture{source}: {chain}."),
                MissingFile => format!("Missing file{source}: {chain}."),
                ConflictingAsset => {
                    format!("Asset validity depends on load order. Failing path{source}: {chain}.")
                }
                CircularSprite => format!("Circular sprite inheritance{source}: {chain}."),
                _ => {
                    format!("Sprite validity depends on load order. Failing path{source}: {chain}.")
                }
            }
        }
        UnknownReference => {
            let mut message = match arguments {
                [Argument::Id(id), Argument::ExpectedKind(kind), ..] => {
                    format!("Unknown {kind} '{id}'{source}.")
                }
                _ => "Unknown definition reference.".into(),
            };
            if let [Argument::Id(_), Argument::ExpectedKind(_), rest @ ..] = arguments {
                for link in rest {
                    if let Argument::Id(id) = link {
                        message.push_str(&format!(" Referenced by '{id}'."));
                    }
                }
            }
            if let Some(Argument::SuggestedId(near)) = arguments.last() {
                message.push_str(&format!(" Did you mean '{near}'?"));
            }
            message
        }
        UnknownKind => match d.arguments.first() {
            Some(Argument::SuggestedKind(kind)) => {
                format!("Unknown registry kind. Did you mean '{kind}'?")
            }
            _ => "Unknown registry kind.".into(),
        },
        MissingField => match d.arguments.first() {
            Some(Argument::FieldName(name)) => format!("Missing field '{name}'."),
            _ => "Missing field.".into(),
        },
        DuplicateField => "Field specified more than once.".into(),
        ForbiddenField => "This field is not allowed here.".into(),
        ParameterConflict => match &d.arguments[..] {
            [
                Argument::Id(name),
                Argument::ExpectedKind(expected),
                Argument::ActualKind(found),
            ] => format!(
                "Script parameter '{name}' requires {expected} here and {found} at another use."
            ),
            _ => "Incompatible types for a script parameter.".into(),
        },
        ConflictingInlineScript => match arguments {
            [Argument::Id(path)] => format!(
                "Dependencies supply different bodies for inline script '{path}'. Skipped expansion."
            ),
            _ => "Conflicting inline scripts. Skipped expansion.".into(),
        },
        ConflictingSignatures => {
            let [Argument::Id(id)] = arguments else {
                unreachable!()
            };
            format!(
                "Conflicting signatures for '{id}'{source}. Only shared requirements were checked."
            )
        }
        MissingArgument | UnknownArgument | DuplicateArgument | InvalidArgument => {
            let [Argument::Id(id), Argument::FieldName(name), details @ ..] = arguments else {
                return "Invalid script call.".into();
            };
            match (d.code, details) {
                (MissingArgument, _) => format!("Missing argument '{name}' for {id}{source}."),
                (DuplicateArgument, _) => {
                    format!("Argument '{name}' occurs more than once in {id}{source}.")
                }
                (UnknownArgument, [Argument::SuggestedId(near)]) => {
                    format!("Unknown argument '{name}' for {id}{source}. Did you mean '{near}'?")
                }
                (UnknownArgument, _) => format!("Unknown argument '{name}' for {id}{source}."),
                (_, [Argument::ExpectedKind(ty), ..]) => {
                    format!("Argument '{name}' for {id}{source} requires {ty}.")
                }
                _ => format!("Invalid argument '{name}' for {id}{source}."),
            }
        }
        InvalidOperator => "Expected '='.".into(),
        InvalidValue => {
            let forms = d
                .arguments
                .iter()
                .filter_map(|arg| match arg {
                    Argument::ExpectedForm(form) => Some(form.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            format!("Expected {}.", forms.join(" or "))
        }
        EventTargetOverwrite => match arguments {
            [
                Argument::Id(name),
                Argument::ExpectedForm(previous),
                Argument::ScopeType(found),
            ] => format!(
                "Saving {found} as '{name}' can replace an incompatible {previous} target{source}."
            ),
            _ => "This save can replace an incompatible event target.".into(),
        },
        ScopeMismatch => match arguments {
            [
                Argument::FieldName(name),
                Argument::ScopeSlot(slot),
                Argument::ExpectedForm(expected),
                Argument::ScopeType(found),
            ] => format!("{name}{source} requires {expected} in {slot}, found {found}."),
            [
                Argument::Id(id),
                Argument::ExpectedKind(expected),
                Argument::ActualKind(found),
            ] => format!("Mismatched event kind for {id}. Expected {expected}, found {found}."),
            [
                Argument::FieldName(name),
                Argument::ExpectedForm(expected),
                Argument::ScopeType(found),
            ] => format!("Mismatched scope for {name}. Expected {expected}, found {found}."),
            _ => "Mismatched scope.".into(),
        },
        UnknownField => "Unknown field.".into(),
        MissingEntry => "Expected src/mod.pdx or a plain game file.".into(),
        MissingName => "Expected a name.".into(),
        MissingClosingBrace => "Expected a closing brace.".into(),
        MissingValue => "Expected a value.".into(),
        UnexpectedToken => "Unexpected token.".into(),
        UnterminatedString => "Expected a closing quote.".into(),
        InvalidToken => "Invalid token.".into(),
        Syntax => "Invalid syntax.".into(),
        NestingLimit => "Nesting limit exceeded.".into(),
        StrayClosingBrace => "Closing brace has no matching opening brace.".into(),
        UnclosedAtEof => "Block is still open at the end of the file.".into(),
        OperatorLessEntry => "Expected an operator after the name.".into(),
    }
}
