use super::{index, references, values};
use crate::{
    Argument, AssetReference, Code, Diagnostic, ExpansionFrame, FileInventory, Origin, Project,
    ResolvedReference, Severity, asset_definitions,
    registry::{assets, file_definitions},
};
use salsa::Database;
use std::collections::{BTreeSet, HashMap, HashSet};

pub(super) fn is_kind(kind: &str) -> bool {
    kind.split('.').next() == Some("sprite")
}

struct Source<'a> {
    name: Option<&'a str>,
    assets: &'a crate::Assets,
    ids: &'a references::Index,
    files: &'a FileInventory,
}

struct Lookup<'a> {
    sources: Vec<Source<'a>>,
    resolved: HashMap<String, Outcome>,
    cycles: HashSet<String>,
}

pub(super) fn check(
    db: &dyn Database,
    project: Project,
    uses: Vec<&ResolvedReference>,
    out: &mut Vec<Diagnostic>,
) {
    let mut sources = vec![Source {
        name: None,
        assets: asset_definitions(db, project),
        ids: index(db, project, true),
        files: project.inventory(db),
    }];
    let vanilla = project.vanilla(db).iter().map(|f| ("vanilla", f));
    let dependencies = project
        .dependencies(db)
        .iter()
        .map(|(name, f)| (name.as_str(), f));
    for (name, facts) in vanilla.chain(dependencies) {
        sources.push(Source {
            name: Some(name),
            assets: &facts.assets,
            ids: &facts.ids,
            files: &facts.inventory,
        });
    }
    let mut lookup = Lookup {
        sources,
        resolved: HashMap::new(),
        cycles: HashSet::new(),
    };
    let start = out.len();
    let mut disputed = Vec::new();
    for &file in project.files(db) {
        let definitions = &file_definitions(db, project, file).definitions;
        let Some(sprites) = definitions.index.get("sprite") else {
            continue;
        };
        for (id, items) in sprites {
            let first = out.len();
            for item in items {
                assets::visit_references("sprite", item, |reference, span| match reference {
                    AssetReference::SpriteTexture(path) => {
                        if !lookup.exists(&path) {
                            report(
                                out,
                                &item.origin_at(span),
                                Code::MissingTexture,
                                vec![Argument::Id(path)],
                            );
                        }
                    }
                    AssetReference::ParentSprite(parent) | AssetReference::SpriteSheet(parent)
                        if !values::deferred(&parent) =>
                    {
                        lookup.check_use(&parent, None, Some(id), &item.origin_at(span), out);
                    }
                    _ => {}
                });
            }
            if out[first..].iter().any(|d| d.severity == Severity::Error)
                && lookup.has_working_alternative(id, &uses)
            {
                disputed.extend(out.drain(first..).map(|d| (id, d)));
            }
        }
    }
    for site in uses {
        let subtype = site.expected.strip_prefix("sprite.");
        lookup.check_use(&site.id, subtype, None, &site.origin, out);
    }
    // Warn at each affected use, or at the local path for an unused sprite.
    let end = out.len();
    for (id, mut problem) in disputed {
        let mut used = false;
        for warning in &mut out[start..end] {
            if warning.code == Code::ConflictingSprite
                && matches!(warning.arguments.first(), Some(Argument::Id(name)) if name == id)
            {
                warning.related.push(problem.location.clone());
                used = true;
            }
        }
        if !used {
            problem.code = Code::ConflictingSprite;
            problem.severity = Severity::Warning;
            problem.arguments.insert(0, Argument::Id(id.clone()));
            out.push(problem);
        }
    }
}

fn report(out: &mut Vec<Diagnostic>, origin: &Origin, code: Code, arguments: Vec<Argument>) {
    let mut related = Vec::new();
    if let Some(ExpansionFrame::Call(call)) = origin.expansion.first() {
        related.push(call.clone());
    }
    out.push(Diagnostic {
        code,
        severity: if code == Code::ConflictingSprite {
            Severity::Warning
        } else {
            Severity::Error
        },
        location: origin.source.clone(),
        arguments,
        related,
        scope_source: None,
    });
}

#[derive(Clone)]
struct Failure {
    code: Code,
    chain: Vec<String>,
    libraries: BTreeSet<String>,
    local: bool,
}

// A single declaration requires every link. Alternative declarations need
// only one success to turn a definite failure into a load-order warning.
#[derive(Clone)]
struct Outcome {
    possible: bool,
    cyclic: bool,
    failures: Vec<Failure>,
}

impl Outcome {
    fn valid() -> Self {
        Self {
            possible: true,
            cyclic: false,
            failures: Vec::new(),
        }
    }

    fn failed(code: Code, target: &str) -> Self {
        Self {
            possible: false,
            cyclic: code == Code::CircularSprite,
            failures: vec![Failure {
                code,
                chain: vec![target.into()],
                libraries: BTreeSet::new(),
                local: false,
            }],
        }
    }

    fn declaration(name: &str, source: Option<&str>, links: impl Iterator<Item = Self>) -> Self {
        let mut result = Self::valid();
        for link in links {
            result.possible &= link.possible;
            result.cyclic |= link.cyclic;
            result.failures.extend(link.failures);
        }
        for failure in &mut result.failures {
            failure.chain.push(name.into());
            if let Some(source) = source {
                failure.libraries.insert(source.into());
            } else {
                failure.local = true;
            }
        }
        result
    }

    fn alternatives(candidates: impl Iterator<Item = Self>) -> Self {
        let mut result = Self {
            possible: false,
            ..Self::valid()
        };
        for candidate in candidates {
            result.possible |= candidate.possible;
            result.cyclic |= candidate.cyclic;
            // Keep one failing declaration as evidence. Its independent
            // texture and inheritance failures must survive together.
            if !candidate.failures.is_empty() {
                result.failures = candidate.failures;
            }
        }
        result
    }
}

enum Step<'a> {
    Visit(&'a str, Option<&'a str>),
    Declaration {
        name: &'a str,
        source: Option<&'a str>,
        links: usize,
    },
    Alternatives {
        name: &'a str,
        start: usize,
        cache: bool,
    },
    Texture(&'a str),
}

impl Source<'_> {
    fn schedule<'a>(&'a self, name: &'a str, subtype: Option<&str>, stack: &mut Vec<Step<'a>>) {
        let Some(types) = self.ids.get("sprite").and_then(|ids| ids.get(name)) else {
            return;
        };
        if !references::matches_subtype(types, subtype) {
            return;
        }
        let Some(definitions) = self.assets.get("sprite").and_then(|ids| ids.get(name)) else {
            stack.push(Step::Declaration {
                name,
                source: self.name,
                links: 0,
            });
            return;
        };
        for definition in definitions {
            if !references::matches_subtype(&definition.subtypes, subtype) {
                continue;
            }
            let links = &definition.relationships;
            stack.push(Step::Declaration {
                name,
                source: self.name,
                links: links.len(),
            });
            for link in links {
                stack.push(match link {
                    AssetReference::SpriteTexture(path) => Step::Texture(path),
                    AssetReference::ParentSprite(parent) | AssetReference::SpriteSheet(parent) => {
                        Step::Visit(parent, None)
                    }
                    _ => unreachable!("non-sprite relationship"),
                });
            }
        }
    }
}

impl Lookup<'_> {
    fn exists(&self, path: &str) -> bool {
        let present = |file: &str| self.sources.iter().any(|s| s.files.contains(file));
        if values::deferred(path) || present(path) {
            return true;
        }
        // Stellaris 4.6.2 tries the DDS variant of a TGA name, then
        // the original name (macOS arm64, 0x10254c33c..0x10254c3d4).
        path.rsplit_once('.').is_some_and(|(stem, ext)| {
            ext.eq_ignore_ascii_case("tga") && present(&format!("{stem}.dds"))
        })
    }

    // A subtype can exclude a working definition in another source.
    fn has_working_alternative(&mut self, id: &str, uses: &[&ResolvedReference]) -> bool {
        let shared = self.sources.iter().skip(1).any(|s| {
            s.assets
                .get("sprite")
                .is_some_and(|ids| ids.contains_key(id))
        });
        shared
            && self.resolve(id, None).possible
            && uses.iter().filter(|site| site.id == id).all(|site| {
                self.resolve(id, site.expected.strip_prefix("sprite."))
                    .possible
            })
    }

    fn check_use(
        &mut self,
        id: &str,
        subtype: Option<&str>,
        owner: Option<&str>,
        at: &Origin,
        out: &mut Vec<Diagnostic>,
    ) {
        let result = self.resolve(id, subtype);
        for mut failure in result.failures {
            failure.chain.reverse();
            if result.possible {
                report(
                    out,
                    at,
                    Code::ConflictingSprite,
                    failure.arguments(Code::ConflictingSprite),
                );
                break;
            }
            let code = failure.code;
            if failure.local {
                // Local errors belong on the offending link. Report a cycle
                // once, at a project edge that is part of the loop.
                if code != Code::CircularSprite
                    || failure.chain.first() != failure.chain.last()
                    || failure.chain.iter().rev().nth(1).map(String::as_str) != owner
                    || !self
                        .cycles
                        .insert(failure.chain.iter().min().unwrap().clone())
                {
                    continue;
                }
            }
            report(out, at, code, failure.arguments(code));
        }
    }

    // Parent chains can span arbitrarily many files. Walk them in
    // postorder without consuming one Rust call frame per sprite.
    fn resolve(&mut self, id: &str, subtype: Option<&str>) -> Outcome {
        let mut stack = vec![Step::Visit(id, subtype)];
        let mut active = HashSet::new();
        let mut results = Vec::new();
        while let Some(step) = stack.pop() {
            match step {
                Step::Visit(name, subtype) => {
                    if subtype.is_none()
                        && let Some(result) = self.resolved.get(name)
                    {
                        results.push(result.clone());
                        continue;
                    }
                    if values::deferred(name) {
                        results.push(Outcome::valid());
                        continue;
                    }
                    if !active.insert(name) {
                        results.push(Outcome::failed(Code::CircularSprite, name));
                        continue;
                    }
                    let start = stack.len();
                    stack.push(Step::Alternatives {
                        name,
                        start: results.len(),
                        cache: subtype.is_none(),
                    });
                    for source in &self.sources {
                        source.schedule(name, subtype, &mut stack);
                    }
                    if stack.len() == start + 1 {
                        results.push(Outcome::failed(Code::UnknownReference, name));
                    }
                }
                Step::Texture(path) => results.push(if self.exists(path) {
                    Outcome::valid()
                } else {
                    Outcome::failed(Code::MissingTexture, path)
                }),
                Step::Declaration {
                    name,
                    source,
                    links: count,
                } => {
                    let links = results.drain(results.len() - count..);
                    let declaration = Outcome::declaration(name, source, links);
                    results.push(declaration);
                }
                Step::Alternatives { name, start, cache } => {
                    active.remove(name);
                    let result = Outcome::alternatives(results.drain(start..));
                    // Only cycles depend on which ancestors are active.
                    if cache && !result.cyclic {
                        self.resolved.insert(name.into(), result.clone());
                    }
                    results.push(result);
                }
            }
        }
        results.pop().unwrap()
    }
}

impl Failure {
    fn arguments(self, code: Code) -> Vec<Argument> {
        let mut args: Vec<_> = self.chain.into_iter().map(Argument::Id).collect();
        if code == Code::UnknownReference {
            // The missing name is the end of the chain, not the sprite
            // that was successfully resolved in the author's script.
            args.rotate_right(1);
            args.insert(1, Argument::ExpectedKind("sprite".into()));
        }
        if !self.libraries.is_empty() {
            args.push(Argument::Library(
                self.libraries.into_iter().collect::<Vec<_>>().join(", "),
            ));
        }
        args
    }
}
