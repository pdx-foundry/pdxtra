use super::{Encoding, Result, Workspace, notify};
use gen_lsp_types::{
    Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity as Level, Location, Position,
    PublishDiagnosticsParams, Range, Uri,
};
use lsp_server::Connection;
use pdx_analysis::{Database, Severity, diagnostics, message};
use salsa::Database as _;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};

pub struct Document {
    text: Arc<str>,
    lines: Vec<usize>,
    encoding: Encoding,
}

impl Document {
    pub fn new(text: Arc<str>, encoding: Encoding) -> Self {
        let lines = pdx_analysis::line_starts(&text);
        Self {
            text,
            lines,
            encoding,
        }
    }

    pub fn source(text: Arc<str>, encoding: Encoding, hidden_bom: bool) -> Self {
        let mut doc = Self::new(text, encoding);
        if hidden_bom && doc.text.starts_with('\u{feff}') {
            doc.lines[0] = '\u{feff}'.len_utf8();
        }
        doc
    }

    pub fn cursor(&self, pos: Position) -> Result<usize> {
        let offset = self.offset(pos)?;
        if self.position(offset) != pos {
            return Err("Position outside document".into());
        }
        Ok(offset)
    }

    pub fn offset(&self, pos: Position) -> Result<usize> {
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

    pub fn position(&self, offset: usize) -> Position {
        let offset = self.text.floor_char_boundary(offset.max(self.lines[0]));
        let line = self.lines.partition_point(|&start| start <= offset) - 1;
        let prefix = self.text[self.lines[line]..offset].trim_end_matches('\r');
        let column = match self.encoding {
            Encoding::Utf8 => prefix.len(),
            Encoding::Utf16 => prefix.encode_utf16().count(),
        };
        Position::new(line as u32, column as u32)
    }

    pub fn range(&self, span: &std::ops::Range<usize>) -> Range {
        Range::new(self.position(span.start), self.position(span.end))
    }
}

pub fn uri(path: &Path) -> Result<Uri> {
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

// VS Code omits the UTF-8 byte-order mark from the editor buffer. Localization
// checks need the original encoding, while edits use the visible text.
fn hidden_bom(path: &Path, text: &str) -> bool {
    let mut prefix = [0; 3];
    path.extension().is_some_and(|ext| ext == "yml")
        && !text.starts_with('\u{feff}')
        && fs::File::open(path)
            .and_then(|mut f| f.read_exact(&mut prefix))
            .is_ok()
        && prefix == *b"\xef\xbb\xbf"
}

pub struct Session {
    pub workspace: Workspace,
    pub plain_files: bool,
    pub sync_failed: bool,
    pub versioned_edits: bool,
    pub apply_fixes: bool,
    pub hides_bom: bool,
    pub tokens: Option<crate::tokens::Legend>,
    pub refresh_tokens: bool,
    pub refresh_hints: bool,
    pub hierarchical_symbols: bool,
    pub completion_snippets: bool,
    pub completion_images: bool,
    pub definition_links: bool,
    pub hidden_boms: BTreeSet<PathBuf>,
    pub open: BTreeMap<PathBuf, (i32, Arc<str>)>,
    sent: BTreeMap<PathBuf, PublishDiagnosticsParams>,
}

impl Session {
    pub fn new(workspace: Workspace, plain_files: bool, hides_bom: bool) -> Self {
        Self {
            workspace,
            plain_files,
            sync_failed: false,
            versioned_edits: false,
            apply_fixes: false,
            hides_bom,
            tokens: None,
            refresh_tokens: false,
            refresh_hints: false,
            hierarchical_symbols: false,
            completion_snippets: false,
            completion_images: false,
            definition_links: false,
            hidden_boms: BTreeSet::new(),
            open: BTreeMap::new(),
            sent: BTreeMap::new(),
        }
    }

    pub fn text(&self, path: &Path) -> Option<Arc<str>> {
        let (_, text) = self.open.get(path)?;
        if self.hidden_boms.contains(path) {
            return Some(format!("\u{feff}{text}").into());
        }
        Some(text.clone())
    }

    pub fn relative(&self, uri: Uri) -> Option<PathBuf> {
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
        encoding: Encoding,
        n: lsp_server::Notification,
    ) -> Result<Vec<PathBuf>> {
        use gen_lsp_types::*;
        let paths = match n.method.as_str() {
            "textDocument/didOpen" => {
                let doc =
                    serde_json::from_value::<DidOpenTextDocumentParams>(n.params)?.text_document;
                let Some(path) = self.relative(doc.uri) else {
                    return Ok(vec![]);
                };
                if !self.plain_files
                    && path != Path::new("pdx.toml")
                    && path.extension().is_none_or(|ext| ext != "pdx")
                {
                    return Ok(vec![]);
                }
                self.hidden_boms.remove(&path);
                if hidden_bom(&self.workspace.root.join(&path), &doc.text) {
                    self.hidden_boms.insert(path.clone());
                }
                self.open
                    .insert(path.clone(), (doc.version, doc.text.into()));
                vec![path]
            }
            "textDocument/didChange" => {
                let params: DidChangeTextDocumentParams = serde_json::from_value(n.params)?;
                let doc = params.text_document;
                let Some(path) = self.relative(doc.text_document_identifier.uri) else {
                    return Ok(vec![]);
                };
                let Some((version, text)) = self.open.get_mut(&path) else {
                    if self.plain_files || path.extension().is_some_and(|ext| ext == "pdx") {
                        return Err("Received a change for an unsynchronized document".into());
                    }
                    return Ok(vec![]);
                };
                if doc.version <= *version {
                    return Err("The editor sent an out-of-order document version".into());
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
                if updated.starts_with('\u{feff}') {
                    self.hidden_boms.remove(&path);
                }
                *text = updated;
                *version = doc.version;
                vec![path]
            }
            "textDocument/didClose" => {
                let doc =
                    serde_json::from_value::<DidCloseTextDocumentParams>(n.params)?.text_document;
                let Some(path) = self.relative(doc.uri) else {
                    return Ok(vec![]);
                };
                self.hidden_boms.remove(&path);
                if self.open.remove(&path).is_none() {
                    return Ok(vec![]);
                }
                vec![path]
            }
            "workspace/didChangeWatchedFiles" => {
                let params: DidChangeWatchedFilesParams = serde_json::from_value(n.params)?;
                let mut changed = Vec::new();
                for event in params.changes {
                    let Some(path) = self.relative(event.uri) else {
                        continue;
                    };
                    // Save with Encoding changes the BOM without editing visible text.
                    if let Some((_, text)) = self.open.get(&path) {
                        let hidden = hidden_bom(&self.workspace.root.join(&path), text);
                        if hidden == self.hidden_boms.contains(&path) {
                            continue;
                        }
                        if hidden {
                            self.hidden_boms.insert(path.clone());
                        } else {
                            self.hidden_boms.remove(&path);
                        }
                    }
                    changed.push(path);
                }
                changed
            }
            _ => return Ok(vec![]),
        };
        Ok(paths)
    }

    pub fn publish(&mut self, connection: &Connection, reports: Reports) -> Result<()> {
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

pub type Reports = BTreeMap<PathBuf, Vec<Diagnostic>>;

pub fn manifest_diagnostics(
    manifest: PathBuf,
    config: Vec<pdx_project::ConfigDiagnostic>,
    overlay: Option<Arc<str>>,
    encoding: Encoding,
    reports: &mut Reports,
) {
    if overlay.is_some() || manifest.exists() || !config.is_empty() {
        let doc = Document::new(
            overlay.unwrap_or_else(|| fs::read_to_string(&manifest).unwrap_or_default().into()),
            encoding,
        );
        let items = reports.entry(manifest).or_default();
        for d in config {
            items.push(Diagnostic {
                range: doc.range(&d.range),
                data: d
                    .missing_rule_revision
                    .map(|revision| json!({"missingRuleRevision":revision})),
                code: Some(d.code.as_str().to_owned().into()),
                severity: Some(if d.code.is_warning() {
                    Level::Warning
                } else {
                    Level::Error
                }),
                message: d.message.into(),
                ..Default::default()
            });
        }
    }
}

#[derive(Debug)]
pub struct Fix {
    pub path: PathBuf,
    pub version: i32,
    pub diagnostic: Diagnostic,
    pub title: String,
    pub edit: gen_lsp_types::TextEdit,
}

pub fn source_diagnostics(
    db: &Database,
    project: pdx_analysis::Project,
    workspace: &Workspace,
    plain_files: bool,
    open: &BTreeMap<PathBuf, (i32, bool)>,
    encoding: Encoding,
    reports: &mut Reports,
) -> Result<Vec<Fix>> {
    let mut fixes = Vec::new();
    let root = &workspace.root;
    let mut files = BTreeMap::new();
    let mut documents = BTreeMap::new();
    let diagnostics = diagnostics(db, project);
    let referenced: BTreeSet<_> = diagnostics
        .iter()
        .flat_map(|d| {
            std::iter::once(&d.location.path).chain(d.related.iter().map(|loc| &loc.path))
        })
        .collect();
    let mut syntax = Vec::new();
    for &file in project.files(db) {
        let path = file.path(db);
        let augmented = path.extension().is_some_and(|ext| ext == "pdx");
        if pdx_analysis::outside_build(db, project, file) {
            syntax.extend(pdx_analysis::tree_diagnostics(
                path,
                pdx_analysis::parse(db, file),
            ));
        }
        if plain_files || augmented {
            reports.entry(root.join(path)).or_default();
        }
        if referenced.contains(path) {
            let relative = path.strip_prefix(root).unwrap_or(path);
            let hidden = open.get(relative).is_some_and(|(_, hidden)| *hidden);
            files.insert(path, file);
            let document = Document::source(file.text(db).clone(), encoding, hidden);
            documents.insert(root.join(path), document);
        }
    }
    for d in diagnostics.iter().chain(&syntax) {
        db.unwind_if_revision_cancelled();
        let path = root.join(&d.location.path);
        // MissingEntry points at the absent source. All other targets must be local inputs.
        if path == *project.entry(db) {
            reports.entry(path.clone()).or_default();
        }
        let Some(items) = reports.get_mut(&path) else {
            continue;
        };
        let document = documents
            .entry(path)
            .or_insert_with(|| Document::new("".into(), encoding));
        let range = document.range(&d.location.range);
        let relative = d
            .location
            .path
            .strip_prefix(root)
            .unwrap_or(&d.location.path);
        let fix = open.get(relative).and_then(|(version, _)| {
            let file = *files.get(&d.location.path)?;
            let (title, edit) = proposed_edit(db, project, file, d, document)?;
            Some((*version, title, edit))
        });
        let diagnostic = Diagnostic {
            range,
            code: Some(d.code.as_str().to_owned().into()),
            severity: Some(match d.severity {
                Severity::Error => Level::Error,
                Severity::Warning => Level::Warning,
                Severity::Info => Level::Information,
            }),
            message: message(d).into(),
            data: Some(json!({"arguments": d.arguments})),
            related_information: related_locations(workspace, d, &mut documents, encoding)?,
            ..Default::default()
        };
        if let Some((version, title, edit)) = fix {
            fixes.push(Fix {
                path: relative.into(),
                version,
                diagnostic: diagnostic.clone(),
                title,
                edit,
            });
        }
        items.push(diagnostic);
    }
    Ok(fixes)
}

fn proposed_edit(
    db: &Database,
    project: pdx_analysis::Project,
    file: pdx_analysis::File,
    d: &pdx_analysis::Diagnostic,
    document: &Document,
) -> Option<(String, gen_lsp_types::TextEdit)> {
    use pdx_analysis::{Argument, Code};
    if !d.related.is_empty() {
        return None;
    }
    if d.code == Code::LocalizationMissingBom {
        return Some((
            "Add UTF-8 byte-order mark".into(),
            gen_lsp_types::TextEdit::new(document.range(&(0..0)), "\u{feff}".into()),
        ));
    }
    if !matches!(d.code, Code::UnknownField | Code::MissingField) {
        return None;
    }
    let [Argument::FieldName(name)] = d.arguments.as_slice() else {
        return None;
    };
    let mut matches = pdx_analysis::field_fixes(db, project, file)
        .iter()
        .filter(|fix| {
            fix.code == d.code && fix.diagnostic == d.location.range && fix.field == *name
        });
    let fix = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    let title = if d.code == Code::UnknownField {
        format!("Change '{name}' to '{}'", fix.replacement)
    } else {
        format!("Insert '{}'", fix.replacement.trim())
    };
    Some((
        title,
        gen_lsp_types::TextEdit::new(document.range(&fix.range), fix.replacement.clone()),
    ))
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
