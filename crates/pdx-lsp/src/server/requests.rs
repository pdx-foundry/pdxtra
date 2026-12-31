use super::*;
use crate::{
    Workspace,
    publish::{Document, uri},
    worker::Job,
};
use gen_lsp_types::{
    BaseSymbolInformation, DocumentSymbol, DocumentSymbolParams, Location, Position,
    ReferenceParams, SymbolInformation, SymbolKind, TextDocumentPositionParams, Uri,
    WorkspaceSymbolParams,
};
use pdx_analysis::{CompletionImage, Database, File, Project};
use salsa::Database as _;
use std::collections::VecDeque;

mod rename;

enum Lookup {
    Completion { snippets: bool, images: bool },
    Hover,
    Documentation,
    Definition { links: bool },
    References { include_declaration: bool },
}

enum Query {
    At(PathBuf, Position, Lookup),
    CompletionDocumentation(CompletionImage),
    Rename(PathBuf, Position, Option<String>, rename::Snapshot),
    Outline(PathBuf),
    ReferenceRanges(PathBuf),
    Hints(PathBuf, gen_lsp_types::Range),
    Tokens(PathBuf, crate::tokens::Legend),
    Search(String),
}

impl Query {
    fn parse(request: Request, session: &Session) -> std::result::Result<Self, Response> {
        let Request { id, method, params } = request;
        let invalid = |error: serde_json::Error| {
            Response::new_err(
                id.clone(),
                ErrorCode::InvalidParams as i32,
                error.to_string(),
            )
        };
        let source = |uri| {
            session.relative(uri).filter(|path| {
                session.plain_files || path.extension().is_some_and(|ext| ext == "pdx")
            })
        };
        match method.as_str() {
            "textDocument/definition"
            | "textDocument/completion"
            | "textDocument/hover"
            | "pdxtra/documentation" => {
                let params: TextDocumentPositionParams =
                    serde_json::from_value(params).map_err(invalid)?;
                let path = source(params.text_document.uri)
                    .ok_or_else(|| Response::new_ok(id, Value::Null))?;
                let lookup = match method.as_str() {
                    "textDocument/completion" => Lookup::Completion {
                        snippets: session.completion_snippets,
                        images: session.completion_images,
                    },
                    "textDocument/hover" => Lookup::Hover,
                    "pdxtra/documentation" => Lookup::Documentation,
                    _ => Lookup::Definition {
                        links: session.definition_links,
                    },
                };
                Ok(Self::At(path, params.position, lookup))
            }
            "pdxtra/completionDocumentation" if session.completion_images => {
                let image = if let Some(name) = params["sprite"].as_str() {
                    CompletionImage::Sprite {
                        name: name.into(),
                        subtype: params["subtype"].as_str().map(String::from),
                    }
                } else if let Some(path) = params["texture"].as_str() {
                    CompletionImage::Texture(path.into())
                } else {
                    return Err(Response::new_ok(id, Value::Null));
                };
                Ok(Self::CompletionDocumentation(image))
            }
            "textDocument/prepareRename" | "textDocument/rename" => {
                if !session.versioned_edits {
                    return Err(rename::refuse(
                        id,
                        "Rename requires versioned document changes",
                    ));
                }
                let (cursor, new) = if method == "textDocument/rename" {
                    let params: gen_lsp_types::RenameParams =
                        serde_json::from_value(params).map_err(invalid)?;
                    (params.text_document_position_params, Some(params.new_name))
                } else {
                    (serde_json::from_value(params).map_err(invalid)?, None)
                };
                let path = source(cursor.text_document.uri)
                    .ok_or_else(|| rename::refuse(id, "Select an editable project source"))?;
                Ok(Self::Rename(
                    path,
                    cursor.position,
                    new,
                    rename::Snapshot::new(session),
                ))
            }
            "textDocument/references" => {
                let params: ReferenceParams = serde_json::from_value(params).map_err(invalid)?;
                let cursor = params.text_document_position_params;
                let path = source(cursor.text_document.uri)
                    .ok_or_else(|| Response::new_ok(id, Value::Null))?;
                Ok(Self::At(
                    path,
                    cursor.position,
                    Lookup::References {
                        include_declaration: params.context.include_declaration,
                    },
                ))
            }
            "textDocument/inlayHint" => {
                let params: gen_lsp_types::InlayHintParams =
                    serde_json::from_value(params).map_err(invalid)?;
                let path = source(params.text_document.uri)
                    .filter(|path| session.open.contains_key(path))
                    .ok_or_else(|| Response::new_ok(id, json!([])))?;
                Ok(Self::Hints(path, params.range))
            }
            "textDocument/semanticTokens/full" if session.tokens.is_some() => {
                let params: gen_lsp_types::SemanticTokensParams =
                    serde_json::from_value(params).map_err(invalid)?;
                let path = source(params.text_document.uri)
                    .filter(|path| session.open.contains_key(path))
                    .ok_or_else(|| Response::new_ok(id, json!({"data":[]})))?;
                Ok(Self::Tokens(path, session.tokens.clone().unwrap()))
            }
            "pdxtra/referenceRanges" => {
                let doc: gen_lsp_types::TextDocumentIdentifier =
                    serde_json::from_value(params).map_err(invalid)?;
                let path = source(doc.uri).ok_or_else(|| Response::new_ok(id, json!([])))?;
                Ok(Self::ReferenceRanges(path))
            }
            "textDocument/documentSymbol" => {
                let params: DocumentSymbolParams =
                    serde_json::from_value(params).map_err(invalid)?;
                let path = source(params.text_document.uri)
                    .ok_or_else(|| Response::new_ok(id, json!([])))?;
                Ok(Self::Outline(path))
            }
            "workspace/symbol" => {
                let params: WorkspaceSymbolParams =
                    serde_json::from_value(params).map_err(invalid)?;
                Ok(Self::Search(params.query.to_lowercase()))
            }
            _ => Err(Response::new_err(
                id,
                ErrorCode::MethodNotFound as i32,
                method,
            )),
        }
    }

    fn empty(&self) -> Value {
        match self {
            Self::At(..) | Self::Rename(..) | Self::CompletionDocumentation(_) => Value::Null,
            Self::Tokens(..) => json!({"data":[]}),
            Self::Hints(..) | Self::Outline(_) | Self::ReferenceRanges(_) | Self::Search(_) => {
                json!([])
            }
        }
    }
}

type Reply = std::result::Result<Response, String>;

#[derive(Default)]
pub(super) struct Requests {
    queue: VecDeque<(RequestId, Query)>,
    active: Option<(Option<RequestId>, Job<Response>)>,
}

impl Requests {
    pub fn enqueue(
        &mut self,
        connection: &Connection,
        request: Request,
        session: &Session,
    ) -> Result<()> {
        let id = request.id.clone();
        match Query::parse(request, session) {
            Ok(query) => self.queue.push_back((id, query)),
            Err(response) => connection.sender.send(response.into())?,
        }
        Ok(())
    }

    pub fn idle(&self) -> bool {
        self.active.is_none()
    }

    pub fn start(
        &mut self,
        connection: &Connection,
        model: Option<&Model>,
        session: &Session,
        encoding: Encoding,
        registrations_pending: bool,
    ) -> Result<()> {
        if !self.idle() {
            return Ok(());
        }
        while let Some((id, query)) = self.queue.pop_front() {
            if matches!(query, Query::Rename(..)) && (session.sync_failed || registrations_pending)
            {
                let refusal = rename::refuse(
                    id,
                    "Project document synchronization is incomplete. Restart the server if this persists",
                );
                connection.sender.send(refusal.into())?;
                continue;
            }
            let Some((model, project)) = model.and_then(|m| Some((m, m.project?))) else {
                let response = if matches!(query, Query::Rename(..)) {
                    rename::refuse(id, "No project is available for rename")
                } else {
                    Response::new_ok(id, query.empty())
                };
                connection.sender.send(response.into())?;
                continue;
            };
            let sources = Sources {
                workspace: session.workspace.clone(),
                encoding,
                hides_bom: session.hides_bom,
                hidden: session.hidden_boms.clone(),
                visible: session
                    .open
                    .iter()
                    .filter(|(_, (_, text))| text.starts_with('\u{feff}'))
                    .map(|(path, _)| path.clone())
                    .collect(),
            };
            let hierarchical = session.hierarchical_symbols;
            let reply_id = id.clone();
            let job = Job::spawn(model.db.clone(), move |db| match query {
                Query::At(path, position, lookup) => {
                    sources.lookup(db, project, reply_id, path, position, lookup)
                }
                Query::CompletionDocumentation(asset) => {
                    let result = asset
                        .resolve(db, project)
                        .and_then(|(path, provider)| sources.image(path, provider))
                        .map(|image| json!({"parts": [{"image": image}]}));
                    Ok(Response::new_ok(reply_id, result))
                }
                Query::Rename(path, position, new, snapshot) => {
                    let result =
                        snapshot.check(&sources, db, project, &path, position, new.as_deref());
                    Ok(match result {
                        Ok(value) => Response::new_ok(reply_id, value),
                        Err(message) => rename::refuse(reply_id, &message.to_string()),
                    })
                }
                Query::Hints(path, range) => {
                    let Some(file) = sources.file(db, project, &path) else {
                        return Ok(Response::new_ok(reply_id, json!([])));
                    };
                    let doc = sources.document(db, file);
                    let (Ok(start), Ok(end)) = (doc.offset(range.start), doc.offset(range.end))
                    else {
                        return Ok(Response::new_err(
                            reply_id,
                            ErrorCode::InvalidParams as i32,
                            "Hint range splits a character".into(),
                        ));
                    };
                    let hints = pdx_analysis::scope_hints(db, project, file);
                    let result = hints[hints.partition_point(|hint| hint.offset < start)..]
                        .iter()
                        .take_while(|hint| hint.offset < end)
                        .map(|hint| {
                            json!({
                                "position": doc.position(hint.offset),
                                "label": hint.label,
                                "paddingLeft": true,
                            })
                        })
                        .collect::<Vec<_>>();
                    Ok(Response::new_ok(reply_id, result))
                }
                Query::Tokens(path, legend) => {
                    let Some(file) = sources.file(db, project, &path) else {
                        return Ok(Response::new_ok(reply_id, json!({"data":[]})));
                    };
                    let highlights = pdx_analysis::highlights(db, project, file);
                    let result = legend.encode(&sources.document(db, file), highlights);
                    Ok(Response::new_ok(reply_id, result))
                }
                Query::ReferenceRanges(path) => {
                    let Some(file) = sources.file(db, project, &path) else {
                        return Ok(Response::new_ok(reply_id, json!([])));
                    };
                    let doc = sources.document(db, file);
                    let ranges = pdx_analysis::reference_ranges(db, project, file.path(db));
                    let ranges = ranges
                        .iter()
                        .map(|range| doc.range(range))
                        .collect::<Vec<_>>();
                    Ok(Response::new_ok(reply_id, ranges))
                }
                Query::Outline(path) => {
                    let Some(file) = sources.file(db, project, &path) else {
                        return Ok(Response::new_ok(reply_id, json!([])));
                    };
                    let result = sources.symbols(db, project, &[file], "", hierarchical)?;
                    Ok(Response::new_ok(reply_id, result))
                }
                Query::Search(query) => {
                    let result = sources.symbols(db, project, project.files(db), &query, false)?;
                    Ok(Response::new_ok(reply_id, result))
                }
            });
            self.active = Some((Some(id), job));
            break;
        }
        Ok(())
    }

    pub fn receiver(&self) -> Receiver<Reply> {
        self.active
            .as_ref()
            .map_or_else(never, |(_, job)| job.result.clone())
    }

    pub fn finish(&mut self, connection: &Connection, result: Reply) -> Result<()> {
        if let Some((Some(id), _)) = self.active.take() {
            let response = match result {
                Ok(response) => response,
                Err(message) => Response::new_err(id, ErrorCode::InternalError as i32, message),
            };
            connection.sender.send(response.into())?;
        }
        Ok(())
    }

    // Reply immediately, then drain the cancelled worker before writing to Salsa.
    pub fn cancel(&mut self, id: &RequestId) -> bool {
        if let Some((active, job)) = &mut self.active
            && active.as_ref() == Some(id)
        {
            job.cancel.cancel();
            *active = None;
            return true;
        }
        self.queue
            .iter()
            .position(|(queued, _)| queued == id)
            .and_then(|i| self.queue.remove(i))
            .is_some()
    }

    pub fn invalidate(&mut self, connection: &Connection, code: ErrorCode) -> Result<()> {
        let active = self.active.as_mut().and_then(|(id, job)| {
            job.cancel.cancel();
            id.take()
        });
        for id in active
            .into_iter()
            .chain(self.queue.drain(..).map(|(id, _)| id))
        {
            connection
                .sender
                .send(Response::new_err(id, code as i32, "Request cancelled".into()).into())?;
        }
        Ok(())
    }
}

struct Sources {
    workspace: Workspace,
    encoding: Encoding,
    hides_bom: bool,
    hidden: BTreeSet<PathBuf>,
    visible: BTreeSet<PathBuf>,
}

impl Sources {
    fn file(&self, db: &Database, project: Project, path: &Path) -> Option<File> {
        let absolute = self.workspace.root.join(path);
        project
            .files(db)
            .iter()
            .copied()
            .find(|f| f.path(db) == &absolute || f.path(db) == path)
    }

    fn document(&self, db: &Database, file: File) -> Document {
        let path = file.path(db);
        let relative = path.strip_prefix(&self.workspace.root).unwrap_or(path);
        Document::source(
            file.text(db).clone(),
            self.encoding,
            (self.hides_bom && !self.visible.contains(relative)) || self.hidden.contains(relative),
        )
    }

    fn uri(&self, path: &Path) -> Result<Uri> {
        uri(&self.workspace.client_path(&self.workspace.root.join(path)))
    }

    fn symbols(
        &self,
        db: &Database,
        project: Project,
        files: &[File],
        query: &str,
        hierarchical: bool,
    ) -> Result<Vec<Value>> {
        let mut result = Vec::new();
        for &file in files {
            db.unwind_if_revision_cancelled();
            let path = file.path(db);
            let mut document = None;
            for symbol in pdx_analysis::symbols(db, project, path) {
                if !query.is_empty() && !symbol.name.to_lowercase().contains(query) {
                    continue;
                }
                let doc = document.get_or_insert_with(|| self.document(db, file));
                result.push(self.symbol_response(path, doc, symbol, hierarchical)?);
            }
        }
        Ok(result)
    }

    fn symbol_response(
        &self,
        path: &Path,
        doc: &Document,
        symbol: &pdx_analysis::Symbol,
        hierarchical: bool,
    ) -> Result<Value> {
        let kind = match symbol.kind.as_str() {
            "scripted_effect" | "scripted_trigger" => SymbolKind::Function,
            "localization_key" => SymbolKind::String,
            kind if kind.ends_with("_flag") => SymbolKind::Boolean,
            "event" => SymbolKind::Event,
            "scripted_variable" => SymbolKind::Constant,
            "event_target" => SymbolKind::Variable,
            _ => SymbolKind::Object,
        };
        let detail = match &symbol.context {
            Some(context) => format!("{} ({context})", symbol.kind),
            None => symbol.kind.clone(),
        };
        let selection = doc.range(&symbol.selection);
        Ok(if hierarchical {
            json!(DocumentSymbol::new(
                symbol.name.clone(),
                Some(detail),
                kind,
                None,
                None,
                doc.range(&symbol.range),
                selection,
                None
            ))
        } else {
            json!(SymbolInformation::new(
                None,
                Location::new(self.uri(path)?, selection),
                BaseSymbolInformation::new(symbol.name.clone(), kind, None, Some(detail))
            ))
        })
    }

    // Only expose files the compiler indexed, inside the selected provider.
    // Keep display paths independent of platform separators and absolute paths.
    fn image(&self, relative: &Path, provider: Option<&pdx_analysis::Facts>) -> Option<Value> {
        let root = match provider {
            Some(provider) => &provider.sources.as_ref()?.root,
            None => &self.workspace.root,
        };
        if !root.is_absolute() {
            return None;
        }
        let root = root.canonicalize().ok()?;
        let path = root.join(relative).canonicalize().ok()?;
        if !path.starts_with(root) || !path.is_file() {
            return None;
        }
        Some(json!({
            "uri": uri(&path).ok()?,
            "path": relative.to_str()?.replace('\\', "/"),
        }))
    }

    fn lookup(
        &self,
        db: &Database,
        project: Project,
        reply_id: RequestId,
        path: PathBuf,
        position: Position,
        lookup: Lookup,
    ) -> Result<Response> {
        let Some(file) = self.file(db, project, &path) else {
            return Ok(Response::new_ok(reply_id, Value::Null));
        };
        let doc = self.document(db, file);
        let offset = match doc.cursor(position) {
            Ok(offset) => offset,
            Err(error) => {
                return Ok(Response::new_err(
                    reply_id,
                    ErrorCode::InvalidParams as i32,
                    error.to_string(),
                ));
            }
        };
        let path = file.path(db);
        let locations = match lookup {
            Lookup::Documentation | Lookup::Hover => {
                let rich = matches!(lookup, Lookup::Documentation);
                // Ordered parts keep presentation in the editor and allow
                // text and icons to be interleaved without sending HTML.
                if rich
                    && let Some(preview) = pdx_analysis::image_preview(db, project, file, offset)
                    && let Some(image) = self.image(preview.path, preview.provider)
                {
                    return Ok(Response::new_ok(
                        reply_id,
                        json!({
                            "range": doc.range(&preview.range),
                            "parts": [{"image": image}]
                        }),
                    ));
                }
                let result = pdx_analysis::hover(db, project, file, offset, |provider, path| {
                    pdx_project::provider_source(provider, path).map(|(_, text)| text)
                })
                .map(|hover| {
                    if rich {
                        return json!({
                            "range": doc.range(&hover.range),
                            "parts": [{"text": hover.text}]
                        });
                    }
                    json!({
                        "contents": {"kind": "plaintext", "value": hover.text},
                        "range": doc.range(&hover.range)
                    })
                });
                return Ok(Response::new_ok(reply_id, result));
            }
            Lookup::Completion { snippets, images } => {
                let suggestions = pdx_analysis::completions(db, project, file, offset);
                let Some(first) = suggestions.first() else {
                    return Ok(Response::new_ok(reply_id, json!([])));
                };
                let range = doc.range(&first.range);
                let by_colon = file.text(db)[..first.range.start].ends_with(':');
                let items = suggestions
                    .iter()
                    .map(|item| {
                        db.unwind_if_revision_cancelled();
                        completion_item(item, range, by_colon, snippets, images)
                    })
                    .collect::<Vec<_>>();
                return Ok(Response::new_ok(reply_id, items));
            }
            Lookup::Definition { links } => {
                let lookup = pdx_analysis::definition_lookup(db, project, path, offset);
                let locations = self.definitions(db, project, &lookup)?;
                if links && let Some(origin) = lookup.origin {
                    let range = doc.range(&origin);
                    let links = locations
                        .into_iter()
                        .map(|loc| {
                            gen_lsp_types::LocationLink::new(
                                Some(range),
                                loc.uri,
                                loc.range,
                                loc.range,
                            )
                        })
                        .collect::<Vec<_>>();
                    return Ok(Response::new_ok(reply_id, links));
                }
                locations
            }
            Lookup::References {
                include_declaration,
            } => {
                let targets =
                    pdx_analysis::references_at(db, project, path, offset, include_declaration);
                self.project_locations(db, project, &targets)?
            }
        };
        Ok(Response::new_ok(reply_id, locations))
    }

    fn project_locations(
        &self,
        db: &Database,
        project: Project,
        targets: &[pdx_analysis::Location],
    ) -> Result<Vec<Location>> {
        let mut locations = Vec::new();
        // Both queries return sorted physical ranges. Build the line index
        // once per destination, even for hundreds of uses in one file.
        for group in targets.chunk_by(|a, b| a.path == b.path) {
            db.unwind_if_revision_cancelled();
            let path = &group[0].path;
            let Some(file) = self.file(db, project, path) else {
                continue;
            };
            let doc = self.document(db, file);
            let uri = self.uri(path)?;
            locations.extend(
                group
                    .iter()
                    .map(|target| Location::new(uri.clone(), doc.range(&target.range))),
            );
        }
        Ok(locations)
    }

    fn definitions(
        &self,
        db: &Database,
        project: Project,
        lookup: &pdx_analysis::DefinitionLookup,
    ) -> Result<Vec<Location>> {
        let mut locations = self.project_locations(db, project, &lookup.targets)?;
        for provider in project.libraries(db) {
            let Some(index) = &provider.sources else {
                continue;
            };
            let mut documents = std::collections::BTreeMap::new();
            for key in &lookup.keys {
                for target in index.declarations.get(key).into_iter().flatten() {
                    db.unwind_if_revision_cancelled();
                    let source = documents
                        .entry(&target.path)
                        .or_insert_with(|| pdx_project::provider_source(provider, &target.path));
                    let Some((path, text)) = source else { continue };
                    // The hash verifies the source. An expanded ID can
                    // map back to a differently spelled template token.
                    if text.get(target.range.clone()).is_none_or(str::is_empty) {
                        continue;
                    }
                    let doc = Document::source(text.clone(), self.encoding, self.hides_bom);
                    locations.push(Location::new(uri(path)?, doc.range(&target.range)));
                }
            }
        }
        Ok(locations)
    }
}

fn completion_item(
    item: &pdx_analysis::Completion,
    range: gen_lsp_types::Range,
    by_colon: bool,
    snippets: bool,
    images: bool,
) -> Value {
    use pdx_analysis::CompletionForm as Form;
    let mut text = item.label.clone();
    if matches!(item.form, Form::Registry { .. }) && by_colon {
        text.insert(0, ' ');
    }
    let suffix = match item.form {
        Form::Function => " ${1:name}($2) {\n\t$0\n}",
        Form::Target => " = { name = ${1:name} scope = ${2:country} }$0",
        Form::Assignment => " = $0",
        Form::Block | Form::Registry { body: true } => " = {\n\t$0\n}",
        Form::Word | Form::Registry { body: false } => "",
    };
    // A rule spelling is literal, even if it contains snippet metacharacters.
    let snippet = snippets && !suffix.is_empty() && !text.contains(['$', '}', '\\']);
    if snippet {
        text.push_str(suffix);
    }
    let mut result = json!({
        "label": item.label,
        "detail": item.detail,
        "textEdit": {"range": range, "newText": text}
    });
    if snippet {
        result["insertTextFormat"] = json!(2);
    }
    if images && let Some(image) = &item.image {
        // No paths are opened while enumerating the list. The editor returns
        // this opaque key only for the row whose documentation it needs.
        result["data"] = json!({"pdxtraImage": match image {
            CompletionImage::Sprite {name, subtype} => json!({"sprite":name, "subtype":subtype}),
            CompletionImage::Texture(path) => json!({"texture":path}),
        }});
    }
    result
}
