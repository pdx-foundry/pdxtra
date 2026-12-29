use super::*;
use crate::{
    publish::{Document, uri},
    worker::Job,
};
use gen_lsp_types::{Location, Position, TextDocumentPositionParams};
use salsa::Database as _;
use std::collections::VecDeque;

struct Query {
    id: RequestId,
    path: PathBuf,
    position: Position,
}

type Reply = std::result::Result<Response, String>;

#[derive(Default)]
pub(super) struct Requests {
    queue: VecDeque<Query>,
    active: Option<(Option<RequestId>, Job<Response>)>,
}

impl Requests {
    pub fn enqueue(
        &mut self,
        connection: &Connection,
        request: Request,
        session: &Session,
    ) -> Result<()> {
        let id = request.id;
        let params = serde_json::from_value::<TextDocumentPositionParams>(request.params);
        let response = match params {
            Err(error) => Response::new_err(id, ErrorCode::InvalidParams as i32, error.to_string()),
            Ok(params) => {
                if let Some(path) = session.relative(params.text_document.uri)
                    && (session.plain_files || path.extension().is_some_and(|ext| ext == "pdx"))
                {
                    self.queue.push_back(Query {
                        id,
                        path,
                        position: params.position,
                    });
                    return Ok(());
                }
                Response::new_ok(id, Value::Null)
            }
        };
        connection.sender.send(response.into())?;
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
    ) -> Result<()> {
        if !self.idle() {
            return Ok(());
        }
        while let Some(Query { id, path, position }) = self.queue.pop_front() {
            let Some((model, project)) = model.and_then(|m| Some((m, m.project?))) else {
                connection
                    .sender
                    .send(Response::new_ok(id, Value::Null).into())?;
                continue;
            };
            let workspace = session.workspace.clone();
            let hides_bom = session.hides_bom;
            let hidden = session.hidden_boms.clone();
            let reply_id = id.clone();
            let job = Job::spawn(model.db.clone(), move |db| {
                let files = project.files(db);
                let absolute = workspace.root.join(&path);
                let Some(file) = files
                    .iter()
                    .find(|f| f.path(db) == &absolute || f.path(db) == &path)
                else {
                    return Ok(Response::new_ok(reply_id, Value::Null));
                };
                let doc = Document::source(
                    file.text(db).clone(),
                    encoding,
                    hides_bom || hidden.contains(&path),
                );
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
                let mut locations = Vec::new();
                for target in pdx_analysis::definitions_at(db, project, file.path(db), offset) {
                    let Some(file) = files.iter().find(|f| f.path(db) == &target.path) else {
                        continue;
                    };
                    let doc = Document::source(
                        file.text(db).clone(),
                        encoding,
                        hides_bom || hidden.contains(&target.path),
                    );
                    let path = workspace.client_path(&workspace.root.join(target.path));
                    locations.push(Location::new(uri(&path)?, doc.range(&target.range)));
                }
                let keys = pdx_analysis::definition_keys(db, project, file.path(db), offset);
                for provider in project.libraries(db) {
                    let Some(index) = &provider.sources else {
                        continue;
                    };
                    let mut documents = std::collections::BTreeMap::new();
                    for key in &keys {
                        for target in index.declarations.get(key).into_iter().flatten() {
                            db.unwind_if_revision_cancelled();
                            let source = documents.entry(&target.path).or_insert_with(|| {
                                pdx_project::provider_source(provider, &target.path)
                            });
                            let Some((path, text)) = source else { continue };
                            // The hash verifies the source. An expanded ID can
                            // map back to a differently spelled template token.
                            if text.get(target.range.clone()).is_none_or(str::is_empty) {
                                continue;
                            }
                            let doc = Document::source(text.clone(), encoding, hides_bom);
                            locations.push(Location::new(uri(path)?, doc.range(&target.range)));
                        }
                    }
                }
                Ok(Response::new_ok(reply_id, locations))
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
            .position(|q| &q.id == id)
            .and_then(|i| self.queue.remove(i))
            .is_some()
    }

    pub fn invalidate(&mut self, connection: &Connection, code: ErrorCode) -> Result<()> {
        let active = self.active.as_mut().and_then(|(id, job)| {
            job.cancel.cancel();
            id.take()
        });
        for id in active.into_iter().chain(self.queue.drain(..).map(|q| q.id)) {
            connection
                .sender
                .send(Response::new_err(id, code as i32, "Request cancelled".into()).into())?;
        }
        Ok(())
    }
}
