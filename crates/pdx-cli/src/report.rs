use pdx_analysis::{Diagnostic, Location, Severity, message};
use serde_json::{Value, json};
use std::{path::Path, process::ExitCode};

pub struct Report {
    json: bool,
    diagnostics: Vec<Value>,
    pub suppressed: usize,
    reduced: bool,
    pub deployment: Option<crate::output::Operation>,
    pub operation: Option<crate::output::Operation>,
    pub cleanup: Option<Value>,
    game: Option<Value>,
}

impl Report {
    pub fn new(json: bool) -> Self {
        Self {
            json,
            diagnostics: Vec::new(),
            suppressed: 0,
            reduced: false,
            deployment: None,
            operation: None,
            cleanup: None,
            game: None,
        }
    }

    pub fn is_json(&self) -> bool {
        self.json
    }

    pub fn info(&mut self, code: &str, message: String) {
        if self.json {
            self.diagnostics
                .push(json!({"code": code, "severity": "info", "message": message}));
        } else {
            println!("{message}");
        }
    }

    pub fn error(&mut self, code: pdx_project::CommandCode, message: String) {
        let code = code.as_str();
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
            path,
            range,
            line,
            message,
            ..
        } = error;
        let severity = if code.is_warning() {
            "warning"
        } else {
            "error"
        };
        let code = code.as_str();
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

    pub fn reduced(&mut self, message: String) {
        self.reduced = true;
        self.warning("reduced-checks", message);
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
            self.diagnostics.push(json!({ "code": code, "severity": severity, "message": message, "path": path, "range": range, "arguments": d.arguments, "related": related }));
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
        self.print(status, false)
    }

    pub fn attempt(self, status: u8) {
        let _ = self.print(status, true);
    }

    fn print(self, status: u8, watch: bool) -> ExitCode {
        if self.json {
            let mut report = json!({
                "compiler_version": env!("CARGO_PKG_VERSION"),
                "complete": !matches!(status, 2 | 3),
                "game": self.game,
                "reduced": self.reduced,
                "diagnostics": self.diagnostics,
                "suppressed": self.suppressed,
            });
            if let Some(op) = self.operation {
                report["operation"] = match self.deployment {
                    Some(deployment) => json!({"build":op,"deployment":deployment}),
                    None => json!(op),
                };
            }
            if let Some(cleanup) = self.cleanup {
                report["operation"] = cleanup;
            }
            if watch {
                report["exit_code"] = json!(status);
            }
            println!("{report}");
        } else if watch {
            eprintln!("Attempt finished with exit code {status}. Watching for changes.");
        }
        ExitCode::from(status)
    }
}

#[cfg(test)]
mod tests;
