use super::{Encoding, Result, Workspace, notify};
use gen_lsp_types::{
    Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity as Level, Location, Position,
    PublishDiagnosticsParams, Range, Uri,
};
use lsp_server::Connection;
use pdx_analysis::{Database, Severity, diagnostics, message};
use pdx_project::{CheckLoader, CheckMode, LoadError, LoadEvent};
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

    fn offset(&self, pos: Position) -> Result<usize> {
        let line = pos.line as usize;
        let Some(&start) = self.lines.get(line) else {
            return Ok(self.text.len());
        };
        let end = self.lines.get(line + 1).copied().unwrap_or(self.text.len());
        let content = self.text[start..end].trim_end_matches(['\r', '\n']);
        let mut units = pos.character as usize;
        for (i, ch) in content.char_indices() {
            if units == 0 {
                return Ok(start + i);
            }
            let width = match self.encoding {
                Encoding::Utf8 => ch.len_utf8(),
                Encoding::Utf16 => ch.len_utf16(),
            };
            units = units.checked_sub(width).ok_or("Edit splits a character")?;
        }
        Ok(start + content.len())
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
    workspace: &Workspace,
    d: &pdx_analysis::Diagnostic,
    documents: &mut BTreeMap<PathBuf, Document>,
    encoding: Encoding,
) -> Result<Option<Vec<DiagnosticRelatedInformation>>> {
    let mut related = Vec::new();
    for loc in &d.related {
        let path = workspace.root.join(&loc.path);
        let doc = documents.entry(path.clone()).or_insert_with(|| {
            Document::new(
                fs::read_to_string(&path).unwrap_or_default().into(),
                encoding,
            )
        });
        related.push(DiagnosticRelatedInformation::new(
            Location::new(uri(&workspace.client_path(&path))?, doc.range(&loc.range)),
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
            uri(&workspace.client_path(path))?
        };
        related.push(DiagnosticRelatedInformation::new(
            Location::new(target, Range::new(pos, pos)),
            "Scope supplied by this rule.".into(),
        ));
    }
    Ok((!related.is_empty()).then_some(related))
}

pub struct Session {
    workspace: Workspace,
    db: Database,
    project: Option<pdx_analysis::Project>,
    loader: CheckLoader,
    open: BTreeMap<PathBuf, (i32, Arc<str>)>,
    config: Reports,
    sent: BTreeMap<PathBuf, PublishDiagnosticsParams>,
}

impl Session {
    pub fn new(workspace: Workspace) -> Self {
        Self {
            workspace,
            db: Database::default(),
            project: None,
            loader: CheckLoader::default(),
            open: BTreeMap::new(),
            config: Reports::new(),
            sent: BTreeMap::new(),
        }
    }

    pub fn reload(&mut self, connection: &Connection, encoding: Encoding) -> Result<()> {
        self.db = Database::default();
        self.project = None;
        self.config.clear();
        self.loader.manifest = self.text(Path::new("pdx.toml"));
        self.loader.descriptor = self.text(Path::new("descriptor.mod"));
        let root = &self.workspace.root;
        let mut config = Vec::new();
        let mut notifications = Vec::new();
        let result =
            self.loader.load(
                &self.db,
                root,
                None,
                CheckMode::Editor,
                false,
                |event| match event {
                    LoadEvent::Config(d) => config.push(d),
                    LoadEvent::Reduced(reason) => notifications
                        .push(("pdxtra/status", json!({"reduced":true,"reason":reason}))),
                    LoadEvent::Warning(_, message) => notifications
                        .push(("window/logMessage", json!({"type":2,"message":message}))),
                    LoadEvent::Game(..) => {}
                },
            );
        for (method, params) in notifications {
            notify(connection, method, params)?;
        }

        manifest_diagnostics(
            connection,
            root,
            config,
            self.loader.manifest.clone(),
            encoding,
            &mut self.config,
        )?;
        match result {
            Ok(project) => {
                for (path, (_, text)) in &self.open {
                    pdx_project::update_file(&mut self.db, project, path, Some(text.clone()))?;
                }
                self.project = Some(project);
            }
            Err(LoadError::Configuration) => {}
            Err(LoadError::Installation(error)) => return Err(error.into()),
            Err(LoadError::Analysis(message)) => return Err(message.into()),
        }
        Ok(())
    }

    fn text(&self, path: &Path) -> Option<Arc<str>> {
        self.open.get(path).map(|(_, text)| text.clone())
    }

    fn relative(&self, uri: Uri) -> Option<PathBuf> {
        if uri.scheme() != "file" {
            return None;
        }
        let path = uri.to_file_path().ok()?;
        let relative = self.workspace.relative(&path)?;
        if relative
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return None;
        }
        Some(relative)
    }

    pub fn apply(
        &mut self,
        connection: &Connection,
        encoding: Encoding,
        n: lsp_server::Notification,
    ) -> Result<bool> {
        use gen_lsp_types::*;
        let paths = match n.method.as_str() {
            "textDocument/didOpen" => {
                let doc =
                    serde_json::from_value::<DidOpenTextDocumentParams>(n.params)?.text_document;
                let Some(path) = self.relative(doc.uri) else {
                    return Ok(false);
                };
                self.open
                    .insert(path.clone(), (doc.version, doc.text.into()));
                vec![path]
            }
            "textDocument/didChange" => {
                let params: DidChangeTextDocumentParams = serde_json::from_value(n.params)?;
                let doc = params.text_document;
                let Some(path) = self.relative(doc.text_document_identifier.uri) else {
                    return Ok(false);
                };
                let Some((version, text)) = self.open.get_mut(&path) else {
                    return Ok(false);
                };
                if doc.version <= *version {
                    return Ok(false);
                }
                let mut updated = text.clone();
                for change in params.content_changes {
                    updated = match change {
                        TextDocumentContentChangeEvent::TextDocumentContentChangeWholeDocument(
                            c,
                        ) => c.text.into(),
                        TextDocumentContentChangeEvent::TextDocumentContentChangePartial(c) => {
                            let document = Document::new(updated, encoding);
                            let start = document.offset(c.range.start)?;
                            let end = document.offset(c.range.end)?;
                            if start > end {
                                return Err("Reversed edit range".into());
                            }
                            let mut next = document.text.to_string();
                            next.replace_range(start..end, &c.text);
                            next.into()
                        }
                    };
                }
                *text = updated;
                *version = doc.version;
                vec![path]
            }
            "textDocument/didClose" => {
                let doc =
                    serde_json::from_value::<DidCloseTextDocumentParams>(n.params)?.text_document;
                let Some(path) = self.relative(doc.uri) else {
                    return Ok(false);
                };
                if self.open.remove(&path).is_none() {
                    return Ok(false);
                }
                vec![path]
            }
            "workspace/didChangeWatchedFiles" => {
                let params: DidChangeWatchedFilesParams = serde_json::from_value(n.params)?;
                params
                    .changes
                    .into_iter()
                    .filter_map(|e| self.relative(e.uri))
                    .filter(|path| !self.open.contains_key(path))
                    .collect()
            }
            _ => return Ok(false),
        };
        if paths.is_empty() {
            return Ok(false);
        }
        if paths
            .iter()
            .any(|p| p == Path::new("pdx.toml") || p == Path::new("descriptor.mod"))
        {
            self.reload(connection, encoding)?;
        } else if let Some(project) = self.project {
            for path in paths {
                let text = self.text(&path);
                pdx_project::update_file(&mut self.db, project, &path, text)?;
            }
        }
        Ok(true)
    }

    pub fn publish(&mut self, connection: &Connection, encoding: Encoding) -> Result<()> {
        let mut reports = self.config.clone();
        if let Some(project) = self.project {
            source_diagnostics(&self.db, project, &self.workspace, encoding, &mut reports)?;
        }
        let mut next = BTreeMap::new();
        for (path, items) in reports {
            let version = self
                .open
                .get(path.strip_prefix(&self.workspace.root)?)
                .map(|(v, _)| *v);
            let params = PublishDiagnosticsParams::new(
                uri(&self.workspace.client_path(&path))?,
                version,
                items,
            );
            if self.sent.remove(&path).as_ref() != Some(&params) {
                notify(connection, "textDocument/publishDiagnostics", json!(params))?;
            }
            next.insert(path, params);
        }
        for (path, old) in &self.sent {
            let version = self
                .open
                .get(path.strip_prefix(&self.workspace.root)?)
                .map(|(v, _)| *v);
            let clear = PublishDiagnosticsParams::new(old.uri.clone(), version, vec![]);
            notify(connection, "textDocument/publishDiagnostics", json!(clear))?;
        }
        self.sent = next;
        Ok(())
    }
}

type Reports = BTreeMap<PathBuf, Vec<Diagnostic>>;

fn manifest_diagnostics(
    connection: &Connection,
    root: &Path,
    config: Vec<pdx_project::ConfigDiagnostic>,
    overlay: Option<Arc<str>>,
    encoding: Encoding,
    reports: &mut Reports,
) -> Result<()> {
    let manifest = root.join("pdx.toml");

    if overlay.is_some() || manifest.exists() || config.iter().any(|d| d.path == manifest) {
        let doc = Document::new(
            overlay.unwrap_or_else(|| fs::read_to_string(&manifest).unwrap_or_default().into()),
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
    workspace: &Workspace,
    encoding: Encoding,
    reports: &mut Reports,
) -> Result<()> {
    let root = &workspace.root;
    let mut documents = BTreeMap::new();
    let diagnostics = diagnostics(db, project);
    let related: std::collections::BTreeSet<_> = diagnostics
        .iter()
        .flat_map(|d| d.related.iter().map(|loc| &loc.path))
        .collect();
    for file in project.files(db) {
        let path = file.path(db);
        if path.extension().is_some_and(|ext| ext == "pdx") {
            reports.entry(path.clone()).or_default();
        } else if !related.contains(path) {
            continue;
        }
        documents.insert(
            root.join(path),
            Document::new(file.text(db).clone(), encoding),
        );
    }
    for d in diagnostics {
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
            related_information: related_locations(workspace, d, &mut documents, encoding)?,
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

#[test]
fn offsets_count_negotiated_units() {
    for (encoding, column) in [(Encoding::Utf8, 6), (Encoding::Utf16, 3)] {
        let doc = Document::new("first\r\né🚀tail".into(), encoding);
        assert_eq!(doc.offset(Position::new(1, column)).unwrap(), 13);
        assert!(doc.offset(Position::new(1, column - 1)).is_err());
    }
}
