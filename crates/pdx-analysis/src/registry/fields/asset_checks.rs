use super::{analysis::AssetUses, index, references, values};
use crate::{
    Argument, AssetReference, Code, Diagnostic, ExpansionFrame, FileInventory, Location, Origin,
    Project, ResolvedReference, Severity, asset_definitions,
    registry::{assets, file_definitions},
};
use salsa::Database;
use std::collections::{BTreeSet, HashMap, HashSet};

pub(super) fn is_kind(kind: &str) -> bool {
    matches!(
        kind.split('.').next(),
        Some("sprite" | "sound_effect" | "model_entity")
    )
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Use {
    source: AssetUses,
    index: usize,
    expected: String,
    id: String,
}

impl Use {
    pub(super) fn new(source: AssetUses, index: usize, site: &ResolvedReference) -> Self {
        Self {
            source,
            index,
            expected: site.expected.clone(),
            id: site.id.clone(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key<'a> {
    kind: &'a str,
    name: &'a str,
}

impl<'a> Key<'a> {
    fn site(site: &'a Use) -> (Self, Option<&'a str>) {
        let (kind, subtype) = site
            .expected
            .split_once('.')
            .map_or((site.expected.as_str(), None), |(k, s)| (k, Some(s)));
        (
            Self {
                kind,
                name: &site.id,
            },
            subtype,
        )
    }

    fn conflict_arguments(self, mut args: Vec<Argument>) -> Vec<Argument> {
        // The same name can denote a sound and an effect, or an entity and a mesh.
        if self.kind != "sprite" {
            args.insert(1, Argument::ExpectedKind(self.kind.into()));
        }
        args
    }

    fn conflict(self) -> Code {
        if self.kind == "sprite" {
            Code::ConflictingSprite
        } else {
            Code::ConflictingAsset
        }
    }
}

struct Source<'a> {
    name: Option<&'a str>,
    assets: &'a crate::Assets,
    ids: &'a references::Index,
    files: &'a FileInventory,
}

struct Lookup<'a> {
    sources: Vec<Source<'a>>,
    textures: &'a HashSet<String>,
    resolved: HashMap<String, HashMap<String, Outcome>>,
    cycles: HashSet<String>,
}

// filename[dir] searches by basename throughout the directory tree.
#[salsa::tracked(returns(ref))]
pub(super) fn file_names(db: &dyn Database, project: Project, dir: String) -> HashSet<String> {
    let prefix = format!("{}/", dir.trim_end_matches('/'));
    std::iter::once(project.inventory(db))
        .chain(project.libraries(db).map(|f| &f.inventory))
        .flat_map(|files| files.paths())
        .filter(|path| {
            path.get(..prefix.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(&prefix))
        })
        .filter_map(|path| path.rsplit('/').next())
        .map(str::to_ascii_lowercase)
        .collect()
}

pub(super) fn texture_exists(file: &str, exists: impl Fn(&str) -> bool) -> bool {
    // Stellaris 4.6.2 tries DDS for TGA (macOS arm64, 0x10254c33c..0x10254c3d4).
    exists(file)
        || file.rsplit_once('.').is_some_and(|(stem, ext)| {
            ext.eq_ignore_ascii_case("tga") && exists(&format!("{stem}.dds"))
        })
}

pub(super) fn check(db: &dyn Database, project: Project, uses: Vec<&Use>) -> Vec<Problem> {
    let mut out = Vec::new();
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
        textures: file_names(db, project, "gfx/models".into()),
        sources,
        resolved: HashMap::new(),
        cycles: HashSet::new(),
    };
    let mut disputed = Vec::new();
    for &file in assets::asset_files(db, project) {
        let definitions = &file_definitions(db, project, file).definitions;
        for kind in assets::LINKED_KINDS {
            let Some(ids) = definitions.index.get(kind) else {
                continue;
            };
            let path = assets::declaration_path(db, project, file, &project.rules(db).kinds[kind]);
            for (name, items) in ids {
                let key = Key { kind, name };
                let first = out.len();
                for item in items {
                    assets::visit_references(kind, item, |reference, span| {
                        let site = Site::Declaration(item.origin_at(span));
                        match Link::new(&reference, &path) {
                            Link::Definition(target) => {
                                lookup.check_use(target, None, Some(name), &site, &mut out)
                            }
                            Link::File(file) => {
                                if let Some((code, missing)) = lookup.missing(file) {
                                    report(&mut out, &site, code, vec![Argument::Id(missing)]);
                                }
                            }
                        }
                    });
                }
                if out[first..].iter().any(|d| d.severity() == Severity::Error)
                    && lookup.has_working_alternative(key, &uses)
                {
                    disputed.extend(out.drain(first..).map(|d| (key, d)));
                }
            }
        }
    }
    for site in uses {
        let (key, subtype) = Key::site(site);
        lookup.check_use(
            key,
            subtype,
            None,
            &Site::Use(site.source, site.index),
            &mut out,
        );
    }
    // Warn at each affected use, or at the local path for an unused asset.
    let end = out.len();
    for (key, mut problem) in disputed {
        let Site::Declaration(origin) = &problem.site else {
            unreachable!()
        };
        let mut used = false;
        for warning in &mut out[..end] {
            if warning.code == key.conflict()
                && matches!(warning.arguments.first(), Some(Argument::Id(name)) if name == key.name)
                && (key.kind == "sprite"
                    || matches!(warning.arguments.get(1), Some(Argument::ExpectedKind(kind)) if kind == key.kind))
            {
                warning.related.push(origin.source.clone());
                used = true;
            }
        }
        if !used {
            problem.code = key.conflict();
            problem.arguments.insert(0, Argument::Id(key.name.into()));
            problem.arguments = key.conflict_arguments(problem.arguments);
            out.push(problem);
        }
    }
    out
}

// An ordinary edit can move every later use in its file without changing
// a single asset link. Attach their current locations only when reporting.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Site {
    Declaration(Origin),
    Use(AssetUses, usize),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Problem {
    site: Site,
    code: Code,
    arguments: Vec<Argument>,
    related: Vec<Location>,
}

impl Problem {
    fn severity(&self) -> Severity {
        if matches!(self.code, Code::ConflictingSprite | Code::ConflictingAsset) {
            Severity::Warning
        } else {
            Severity::Error
        }
    }

    pub(super) fn diagnostic(&self, db: &dyn Database, project: Project) -> Diagnostic {
        let origin = match &self.site {
            Site::Declaration(origin) => origin,
            Site::Use(source, index) => &source.references(db, project)[*index].origin,
        };
        let mut related = self.related.clone();
        if let Some(ExpansionFrame::Call(call)) = origin.expansion.first() {
            related.insert(0, call.clone());
        }
        Diagnostic {
            code: self.code,
            severity: self.severity(),
            location: origin.source.clone(),
            arguments: self.arguments.clone(),
            related,
            scope_source: None,
        }
    }
}

fn report(out: &mut Vec<Problem>, site: &Site, code: Code, arguments: Vec<Argument>) {
    out.push(Problem {
        site: site.clone(),
        code,
        arguments,
        related: Vec::new(),
    });
}

#[derive(Clone)]
struct Failure {
    expected: Option<String>,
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

    fn failed(code: Code, target: &str, expected: Option<&str>) -> Self {
        Self {
            possible: false,
            cyclic: code == Code::CircularSprite,
            failures: vec![Failure {
                expected: expected.map(str::to_owned),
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
            // link failures must survive together.
            if !candidate.failures.is_empty() {
                result.failures = candidate.failures;
            }
        }
        result
    }
}

enum Step<'a> {
    Visit(Key<'a>, Option<&'a str>),
    Declaration {
        name: &'a str,
        source: Option<&'a str>,
        links: usize,
    },
    Alternatives {
        key: Key<'a>,
        start: usize,
        cache: bool,
    },
    File(FileTarget<'a>),
}

enum Link<'a> {
    Definition(Key<'a>),
    File(FileTarget<'a>),
}

enum FileTarget<'a> {
    Mesh(&'a str),
    Audio { script: &'a str, file: &'a str },
    Texture { file: &'a str, by_name: bool },
}

pub(in crate::registry) fn asset_identity(reference: &AssetReference) -> Option<(&str, &str)> {
    match Link::new(reference, "") {
        Link::Definition(key) => Some((key.kind, key.name)),
        Link::File(_) => None,
    }
}

impl<'a> Link<'a> {
    fn new(reference: &'a AssetReference, script: &'a str) -> Self {
        use AssetReference::*;
        match reference {
            ParentSprite(name) | SpriteSheet(name) => Self::Definition(Key {
                kind: "sprite",
                name,
            }),
            SoundEffect(name) => Self::Definition(Key {
                kind: "sound_effect",
                name,
            }),
            Sound(name) => Self::Definition(Key {
                kind: "sound",
                name,
            }),
            Mesh(name) => Self::Definition(Key {
                kind: "model_mesh",
                name,
            }),
            MeshFile(file) => Self::File(FileTarget::Mesh(file)),
            AudioFile(file) => Self::File(FileTarget::Audio { script, file }),
            SpriteTexture(file) | MeshTexture(file) => Self::File(FileTarget::Texture {
                file,
                by_name: matches!(reference, MeshTexture(_)) && !file.contains(['/', '\\']),
            }),
        }
    }
}

impl Source<'_> {
    fn schedule<'a>(&'a self, key: Key<'a>, subtype: Option<&str>, stack: &mut Vec<Step<'a>>) {
        let Key { kind, name } = key;
        let Some(types) = self.ids.get(kind).and_then(|ids| ids.get(name)) else {
            return;
        };
        if !references::matches_subtype(types, subtype) {
            return;
        }
        let Some(definitions) = self.assets.get(kind).and_then(|ids| ids.get(name)) else {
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
                stack.push(match Link::new(link, &definition.path) {
                    Link::Definition(key) => Step::Visit(key, None),
                    Link::File(file) => Step::File(file),
                });
            }
        }
    }
}

impl Lookup<'_> {
    fn missing(&self, target: FileTarget) -> Option<(Code, String)> {
        let present = |file: &str| self.sources.iter().any(|s| s.files.contains(file));
        match target {
            FileTarget::Audio { script, file } => {
                if values::deferred(file) {
                    return None;
                }
                let path = script
                    .rsplit_once('/')
                    .map_or_else(|| file.to_owned(), |(dir, _)| format!("{dir}/{file}"));
                (!present(&path)).then_some((Code::MissingFile, path))
            }
            FileTarget::Mesh(file) => (!values::deferred(file) && !present(file))
                .then(|| (Code::MissingFile, file.to_owned())),
            FileTarget::Texture { file, by_name } => {
                let exists = |name: &str| {
                    if by_name {
                        self.textures.contains(&name.to_ascii_lowercase())
                    } else {
                        present(name)
                    }
                };
                let found = values::deferred(file) || texture_exists(file, exists);
                (!found).then(|| (Code::MissingTexture, file.to_owned()))
            }
        }
    }

    fn has_working_alternative(&mut self, key: Key, uses: &[&Use]) -> bool {
        let shared = self.sources.iter().skip(1).any(|s| {
            s.assets
                .get(key.kind)
                .is_some_and(|ids| ids.contains_key(key.name))
        });
        shared
            && self.resolve(key, None).possible
            && uses
                .iter()
                .map(|site| Key::site(site))
                .filter(|(other, _)| *other == key)
                .all(|(_, subtype)| self.resolve(key, subtype).possible)
    }

    fn check_use(
        &mut self,
        key: Key,
        subtype: Option<&str>,
        owner: Option<&str>,
        at: &Site,
        out: &mut Vec<Problem>,
    ) {
        let result = self.resolve(key, subtype);
        for mut failure in result.failures {
            failure.chain.reverse();
            if result.possible {
                let code = key.conflict();
                report(
                    out,
                    at,
                    code,
                    key.conflict_arguments(failure.arguments(code)),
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
    fn resolve(&mut self, key: Key, subtype: Option<&str>) -> Outcome {
        let mut stack = vec![Step::Visit(key, subtype)];
        let mut active = HashSet::new();
        let mut results = Vec::new();
        while let Some(step) = stack.pop() {
            match step {
                Step::Visit(key, subtype) => {
                    let Key { kind, name } = key;
                    if subtype.is_none()
                        && let Some(result) = self.resolved.get(kind).and_then(|ids| ids.get(name))
                    {
                        results.push(result.clone());
                        continue;
                    }
                    if values::deferred(name) {
                        results.push(Outcome::valid());
                        continue;
                    }
                    if !active.insert(key) {
                        results.push(Outcome::failed(Code::CircularSprite, name, None));
                        continue;
                    }
                    let start = stack.len();
                    stack.push(Step::Alternatives {
                        key,
                        start: results.len(),
                        cache: subtype.is_none(),
                    });
                    for source in &self.sources {
                        source.schedule(key, subtype, &mut stack);
                    }
                    if stack.len() == start + 1 {
                        results.push(Outcome::failed(Code::UnknownReference, name, Some(kind)));
                    }
                }
                Step::File(file) => results.push(match self.missing(file) {
                    None => Outcome::valid(),
                    Some((code, path)) => Outcome::failed(code, &path, None),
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
                Step::Alternatives { key, start, cache } => {
                    active.remove(&key);
                    let result = Outcome::alternatives(results.drain(start..));
                    // Only cycles depend on which ancestors are active.
                    if cache && !result.cyclic {
                        self.resolved
                            .entry(key.kind.into())
                            .or_default()
                            .insert(key.name.into(), result.clone());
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
        if code == Code::UnknownReference
            && let Some(kind) = self.expected
        {
            // The missing name is the end of the chain, not the asset
            // that was successfully resolved in the author's script.
            args.rotate_right(1);
            args.insert(1, Argument::ExpectedKind(kind));
        }
        if !self.libraries.is_empty() {
            args.push(Argument::Library(
                self.libraries.into_iter().collect::<Vec<_>>().join(", "),
            ));
        }
        args
    }
}
