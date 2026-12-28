use super::{Encoding, Result, notify};
use gen_lsp_types::{
    Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity as Level, Location, Position,
    PublishDiagnosticsParams, Range, Uri,
};
use lsp_server::Connection;
use pdx_analysis::{Database, Severity, diagnostics, message};
use pdx_project::{CheckMode, LoadError, LoadEvent, load_check};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

struct Document {
    text: Arc<str>,
    lines: Vec<usize>,
    encoding: Encoding,
}

impl Document {
    fn new(text: Arc<str>, encoding: Encoding) -> Self {
        let mut lines = vec![0];
        for (i, byte) in text.bytes().enumerate() {
            if byte == b'\n' || (byte == b'\r' && text.as_bytes().get(i + 1) != Some(&b'\n')) {
                lines.push(i + 1);
            }
        }
        Self {
            text,
            lines,
            encoding,
        }
    }

    fn position(&self, offset: usize) -> Position {
        let offset = self.text.floor_char_boundary(offset);
        let line = self.lines.partition_point(|&start| start <= offset) - 1;
        let prefix = self.text[self.lines[line]..offset].trim_end_matches('\r');
        let column = match self.encoding {
            Encoding::Utf8 => prefix.len(),
            Encoding::Utf16 => prefix.encode_utf16().count(),
        };
        Position::new(line as u32, column as u32)
    }

    fn range(&self, span: &std::ops::Range<usize>) -> Range {
        Range::new(self.position(span.start), self.position(span.end))
    }
}

fn uri(path: &Path) -> Result<Uri> {
    Uri::from_file_path(path).map_err(|_| format!("Invalid file path: {}", path.display()).into())
}

fn related_locations(
    root: &Path,
    d: &pdx_analysis::Diagnostic,
    documents: &mut BTreeMap<PathBuf, Document>,
    encoding: Encoding,
) -> Result<Option<Vec<DiagnosticRelatedInformation>>> {
    let mut related = Vec::new();
    for loc in &d.related {
        let path = root.join(&loc.path);
        let doc = documents.entry(path.clone()).or_insert_with(|| {
            Document::new(
                fs::read_to_string(&path).unwrap_or_default().into(),
                encoding,
            )
        });
        related.push(DiagnosticRelatedInformation::new(
            Location::new(uri(&path)?, doc.range(&loc.range)),
            "Related location".into(),
        ));
    }
    if let Some(source) = &d.scope_source {
        let pos = Position::new(source.line.saturating_sub(1) as u32, 0);
        let path = Path::new(source.file.as_ref());
        let target = if let Some(file) = source.file.strip_prefix("cwtools-stellaris-config/") {
            Uri::parse(&format!(
                "https://github.com/yeager-j/cwtools-stellaris-config/blob/{}/{file}#L{}",
                pdx_rules::REVISION,
                source.line
            ))?
        } else {
            uri(path)?
        };
        related.push(DiagnosticRelatedInformation::new(
            Location::new(target, Range::new(pos, pos)),
            "Scope supplied by this rule.".into(),
        ));
    }
    Ok((!related.is_empty()).then_some(related))
}

pub fn project(connection: &Connection, root: &Path, encoding: Encoding) -> Result<()> {
    let db = Database::default();
    let mut config = Vec::new();
    let mut notifications = Vec::new();
    let result = load_check(
        &db,
        root,
        None,
        CheckMode::Editor,
        false,
        |event| match event {
            LoadEvent::Config(d) => config.push(d),
            LoadEvent::Reduced(reason) => {
                notifications.push(("pdxtra/status", json!({"reduced":true,"reason":reason})))
            }
            LoadEvent::Warning(_, message) => {
                notifications.push(("window/logMessage", json!({"type":2,"message":message})))
            }
            LoadEvent::Game(..) => {}
        },
    );
    for (method, params) in notifications {
        notify(connection, method, params)?;
    }

    let mut reports = Reports::new();
    manifest_diagnostics(connection, root, config, encoding, &mut reports)?;
    match result {
        Ok(project) => source_diagnostics(&db, project, root, encoding, &mut reports)?,
        Err(LoadError::Configuration) => {}
        Err(LoadError::Installation(error)) => return Err(error.into()),
        Err(LoadError::Analysis(message)) => return Err(message.into()),
    }
    for (path, items) in reports {
        let params = PublishDiagnosticsParams::new(uri(&path)?, None, items);
        notify(connection, "textDocument/publishDiagnostics", json!(params))?;
    }
    Ok(())
}

type Reports = BTreeMap<PathBuf, Vec<Diagnostic>>;

fn manifest_diagnostics(
    connection: &Connection,
    root: &Path,
    config: Vec<pdx_project::ConfigDiagnostic>,
    encoding: Encoding,
    reports: &mut Reports,
) -> Result<()> {
    let manifest = root.join("pdx.toml");

    if manifest.exists() || config.iter().any(|d| d.path == manifest) {
        let doc = Document::new(
            fs::read_to_string(&manifest).unwrap_or_default().into(),
            encoding,
        );
        let items = reports.entry(manifest.clone()).or_default();
        for d in config {
            if d.path != manifest {
                notify(
                    connection,
                    "window/showMessage",
                    json!({"type":1,"message":d.message}),
                )?;
                continue;
            }
            items.push(Diagnostic {
                range: doc.range(&d.range),
                code: Some(d.code.to_owned().into()),
                severity: Some(if d.warning {
                    Level::Warning
                } else {
                    Level::Error
                }),
                message: d.message.into(),
                ..Default::default()
            });
        }
    }

    Ok(())
}

fn source_diagnostics(
    db: &Database,
    project: pdx_analysis::Project,
    root: &Path,
    encoding: Encoding,
    reports: &mut Reports,
) -> Result<()> {
    let mut documents = BTreeMap::new();
    for file in project.files(db) {
        let path = file.path(db);
        if path.extension().is_some_and(|ext| ext == "pdx") {
            reports.entry(path.clone()).or_default();
            documents.insert(path.clone(), Document::new(file.text(db).clone(), encoding));
        }
    }
    for d in diagnostics(db, project) {
        let path = &d.location.path;
        if !path.starts_with(root) || !path.extension().is_some_and(|ext| ext == "pdx") {
            continue;
        }
        let document = documents
            .entry(path.clone())
            .or_insert_with(|| Document::new("".into(), encoding));
        let range = document.range(&d.location.range);
        reports.entry(path.clone()).or_default().push(Diagnostic {
            range,
            code: Some(d.code.as_str().to_owned().into()),
            severity: Some(match d.severity {
                Severity::Error => Level::Error,
                Severity::Warning => Level::Warning,
                Severity::Info => Level::Information,
            }),
            message: message(d).into(),
            related_information: related_locations(root, d, &mut documents, encoding)?,
            ..Default::default()
        });
    }
    Ok(())
}

#[test]
fn positions_handle_mixed_line_endings() {
    for encoding in [Encoding::Utf8, Encoding::Utf16] {
        let doc = Document::new("a\rb\r\nc\nd".into(), encoding);
        assert_eq!(doc.position(2), Position::new(1, 0));
        assert_eq!(doc.position(4), Position::new(1, 1));
        assert_eq!(doc.position(5), Position::new(2, 0));
        assert_eq!(doc.position(7), Position::new(3, 0));
    }
}
