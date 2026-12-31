use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use pdx_rules::{Operator, RegistryKind, Rules};
use pdxscript::script::syntax::{Entry, Function, SyntaxNode, SyntaxToken};
use salsa::Database;
mod assets;
mod navigation;
pub use assets::*;
pub use navigation::{
    DefinitionLookup, Highlight, HighlightKind, ImagePreview, Rename, Symbol,
    declaration_locations, definition_keys, definition_lookup, definitions_at, highlights,
    image_preview, provider_declarations, reference_ranges, references_at, rename_at, symbols,
};
pub(crate) mod fields;
pub use fields::completion::{
    Completion, CompletionForm, CompletionImage, FieldFix, Hover, ScopeHint, completions,
    field_fixes, hover, scope_hints,
};
pub(crate) mod inline;
pub use inline::InlineStats;
mod enums;
mod event_contracts;
mod event_names;
mod modules;
mod on_actions;
mod output;
mod plain;
mod scope_casts;
mod target_declarations;
pub use output::Emission;
mod subtypes;
pub(crate) mod variables;
pub use variables::{VariableForm, scripted_variable_names};

use crate::{Argument, Code, Diagnostic, File, Location, Project, Severity, parse};

// Patterns, swaps and aliases borrow the same rule revision. Prepare them
// once so a fresh check does not rescan all rules for every file.
struct Tables<'a> {
    patterns: Vec<enums::Pattern<'a>>,
    swaps: Vec<(&'a str, &'a RegistryKind)>,
    aliases: BTreeMap<&'a str, fields::Aliases<'a>>,
}

self_cell::self_cell! {
    struct RuleTables {
        owner: Arc<Rules>,
        #[covariant]
        dependent: Tables,
    }
}

#[salsa::tracked(returns(ref), no_eq)]
fn rule_tables(db: &dyn Database, project: Project) -> RuleTables {
    RuleTables::new(project.rules(db).clone(), |rules| Tables {
        patterns: enums::patterns(rules),
        swaps: rules
            .kinds
            .values()
            .filter_map(|kind| Some((kind.base_type.as_deref()?, kind)))
            .collect(),
        aliases: fields::alias_index(rules),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Origin {
    pub source: Location,
    pub expansion: Vec<ExpansionFrame>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ExpansionFrame {
    Call(Location),
    Iteration { site: Location, value: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub origin: Origin,
    pub subtypes: BTreeSet<String>,
    /// Changes needed to write this declaration as native script.
    pub emission: Option<Arc<Emission>>,
    map: Option<Arc<inline::SourceMap>>,
    offset: usize,
    // Share the immutable subtree with the parse, including incomplete fields.
    syntax: rowan::GreenNode,
}

impl Item {
    /// Map item-relative UTF-8 byte offsets in [Self::syntax] to the original
    /// source and outermost-first calls. Spans crossing a call belong to its caller.
    pub fn origin_at(&self, span: std::ops::Range<usize>) -> Origin {
        let range = self.offset + span.start..self.offset + span.end;
        if let Some(map) = &self.map {
            return map.origin(range);
        }
        Origin {
            source: Location {
                path: self.origin.source.path.clone(),
                range,
            },
            expansion: vec![],
        }
    }

    // Diagnostics group expansions at the template. Navigation and script
    // arguments prefer the caller when it supplied the entire token.
    fn author_origin(&self, span: std::ops::Range<usize>) -> Origin {
        match &self.map {
            Some(map) => map.author_origin(self.offset + span.start..self.offset + span.end),
            None => self.origin_at(span),
        }
    }

    fn external_script(&self, span: std::ops::Range<usize>) -> Option<&str> {
        self.map
            .as_ref()?
            .external_script(self.offset + span.start..self.offset + span.end)
    }

    /// Offsets are relative to the expanded item.
    pub fn syntax(&self) -> SyntaxNode {
        SyntaxNode::new_root(self.syntax.clone())
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Definitions {
    /// Plain files that match a top-level kind or supply scripted variables, even when empty.
    pub matched_files: usize,
    pub inline: InlineStats,
    pub items: Vec<Arc<Item>>,
    /// Kind, then game id. Retain duplicate declarations in source order.
    pub index: BTreeMap<String, BTreeMap<String, Vec<Arc<Item>>>>,
    pub enum_members: enums::Members,
    pub(crate) enum_declarations: BTreeMap<String, HashSet<Location>>,
    pub output: GeneratedFiles,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, PartialEq, Eq)]
struct FlagDeclaration {
    range: std::ops::Range<usize>,
    name: String,
    kind: String,
    location: Location,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct FileDefinitions {
    targets: Vec<target_declarations::Declaration>,
    flags: Vec<FlagDeclaration>,
    definitions: Definitions,
    variables: variables::FileVariables,
    sites: HashSet<Location>,
    expansion_errors: Vec<Diagnostic>,
}

/// An undeclared source gets syntax diagnostics only in the editor.
pub fn outside_build(db: &dyn Database, project: Project, file: File) -> bool {
    crate::engine::is_augmented(file.path(db)) && !*module_included(db, project, file)
}

// Moving a declaration can change output order without changing which files need checking.
#[salsa::tracked(returns(ref))]
fn module_included(db: &dyn Database, project: Project, file: File) -> bool {
    modules::tree(db, project).includes(file.path(db))
}

// Expanding a file reads the text of each script it calls, including nested
// calls. Salsa can then invalidate those callers when the script changes.
#[salsa::tracked(returns(ref))]
fn file_definitions(db: &dyn Database, project: Project, file: File) -> FileDefinitions {
    let path = file.path(db);
    if pdx_localization::is_localization(path) || inline::script_name(path).is_some() {
        return FileDefinitions::default();
    }

    if outside_build(db, project, file) {
        return FileDefinitions::default();
    }

    collect_definitions(db, project, file, file.text(db), parse(db, file))
}

// Check the source before inline scripts can consume arguments, and check
// assembled script for forms introduced by the expansion.
fn unsupported_forms(path: &Path, root: SyntaxNode) -> Vec<Diagnostic> {
    use pdxscript::script::syntax::Kind;
    let mut diagnostics = Vec::new();
    for node in root.descendants() {
        let form = match node.kind() {
            Kind::Macro => "Macro declaration",
            Kind::MacroCall => "Macro call",
            Kind::Loop => "Build-time loop",
            Kind::Conditional => "Build-time condition",
            Kind::Break => "break!",
            Kind::Continue => "continue!",
            Kind::Reference => "Build-time reference",
            Kind::Parenthesized => "Build-time expression",
            _ => continue,
        };
        diagnostics.push(Diagnostic {
            code: Code::UnsupportedBuildForm,
            severity: Severity::Error,
            location: Location {
                path: path.into(),
                range: node.text_range().into(),
            },
            arguments: vec![Argument::ActualKind(form.into())],
            scope_source: None,
            related: vec![],
        });
    }
    diagnostics
}

fn collect_definitions(
    db: &dyn Database,
    project: Project,
    file: File,
    source: &str,
    original: &pdxscript::script::Parse<'_>,
) -> FileDefinitions {
    let path = file.path(db);
    let rules = project.rules(db);
    if crate::engine::is_augmented(path) {
        let mut diagnostics = unsupported_forms(path, original.syntax());
        if !diagnostics.is_empty() {
            diagnostics.extend(crate::tree_diagnostics(path, original));
            return FileDefinitions {
                definitions: Definitions {
                    diagnostics,
                    ..Default::default()
                },
                ..Default::default()
            };
        }
    }
    let mut depth_limit = inline::MAX_DEPTH;
    let mut text;
    let (expander, map, tree) = loop {
        let mut expander = inline::Expander::new(db, project);
        let Some(expanded) = expander.file(source, path, original.root(), depth_limit) else {
            text = Cow::Borrowed(source);
            break (expander, None, None);
        };
        text = Cow::Owned(expanded.text);
        let tree = pdxscript::script::parse_syntax(&text, crate::engine::mode(path));

        // Scripts can supply matching braces in different calls, so only the
        // assembled text determines block depth. A fatal parse can report a
        // token error at the nesting limit. Keep trees with local repairs.
        if expanded.max_depth > inline::RECOVERY_DEPTH
            && tree.error().is_some()
            && tree.diagnostics().is_empty()
        {
            depth_limit = inline::RECOVERY_DEPTH;
            drop(text);
            continue;
        }
        break (expander, Some(Arc::new(expanded.map)), Some(tree));
    };
    let tree = tree.as_ref().unwrap_or(original);
    let variables = if text.contains('@') {
        variables::collect(tree.root(), map.as_ref())
    } else {
        variables::FileVariables::default()
    };
    let mut result = Definitions {
        diagnostics: crate::tree_diagnostics(path, tree),
        inline: expander.stats,
        ..Default::default()
    };

    let mut flags = Vec::new();
    let mut targets = Vec::new();
    let patterns = &rule_tables(db, project).borrow_dependent().patterns;
    if !crate::engine::is_augmented(path) {
        for pattern in patterns {
            pattern.collect(path, tree.root(), map.as_deref(), &mut result);
        }
        plain::collect(&mut result, rules, path, tree.root(), map.as_ref());
    } else {
        if map.is_some() {
            result
                .diagnostics
                .extend(unsupported_forms(path, tree.syntax()));
        }
        scope_casts::validate(
            &mut result.diagnostics,
            path,
            &rules.scopes,
            &tree.syntax(),
            map.as_deref(),
        );
        (flags, targets) = augmented(
            &mut result,
            rules,
            &project
                .libraries(db)
                .map(|lib| &lib.ids)
                .collect::<Vec<_>>(),
            path,
            modules::output_name(db, project, file).as_ref(),
            tree.root(),
            map.as_ref(),
        );
        // The output still contains expanded definitions with their source maps.
        for pattern in patterns {
            pattern.collect_output(&mut result);
        }
        variables.plan_locals(db, project, &mut result);
        if let Some(map) = &map {
            preserve_inline_calls(&mut result, path, original.root(), map);
        }
    }
    if let Some(map) = map {
        for diagnostic in &mut result.diagnostics {
            // File names already point at the original ID or the owning module.
            if diagnostic.code != Code::InvalidOutputName {
                inline::locate(diagnostic, map.origin(diagnostic.location.range.clone()));
            }
        }
    }
    FileDefinitions {
        flags,
        targets,
        definitions: result,
        variables,
        sites: expander.sites,
        expansion_errors: expander.diagnostics,
    }
}

fn output_key(name: &str) -> String {
    if name.is_ascii() {
        return name.to_ascii_lowercase();
    }
    let mapper = icu_casemap::CaseMapper::new();
    let folded: String = name.chars().map(|ch| mapper.simple_fold(ch)).collect();
    icu_normalizer::ComposingNormalizer::new_nfc()
        .normalize(&folded)
        .into_owned()
}

/// Compare project-relative paths without case or Unicode composition differences.
/// Keep the original spelling for filesystem operations and diagnostics.
pub fn output_path_key(path: &Path) -> PathBuf {
    path.iter()
        .map(|part| match part.to_str() {
            Some(name) => std::ffi::OsString::from(output_key(name)),
            None => part.to_owned(),
        })
        .collect()
}

#[salsa::tracked(returns(ref))]
fn copy_destinations(db: &dyn Database, project: Project) -> BTreeMap<PathBuf, PathBuf> {
    project
        .inventory(db)
        .file_paths()
        .map(|path| (output_path_key(path), path.to_owned()))
        .collect()
}

// A file cannot also be a directory required by the other output.
fn conflicting_copy<'a>(
    copies: &'a BTreeMap<PathBuf, PathBuf>,
    path: &Path,
) -> Option<&'a PathBuf> {
    let key = output_path_key(path);
    if let Some(source) = key.ancestors().find_map(|parent| copies.get(parent)) {
        return Some(source);
    }
    // Descendants are adjacent in component order.
    let (next, source) = copies.range(key.clone()..).next()?;
    next.starts_with(&key).then_some(source)
}

pub(crate) fn output_conflict(
    db: &dyn Database,
    project: Project,
    path: &Path,
    location: &Location,
) -> Option<Diagnostic> {
    let source = conflicting_copy(copy_destinations(db, project), path)?;
    Some(Diagnostic {
        code: Code::OutputConflict,
        severity: Severity::Error,
        location: location.clone(),
        arguments: vec![],
        scope_source: None,
        related: vec![Location {
            path: source.into(),
            range: 0..0,
        }],
    })
}

// Module declarations share invalid-value with ordinary rule checks. The
// module walk has already skipped the child when it reports this error.
pub(crate) fn is_invalid_module_name(
    db: &dyn Database,
    project: Project,
    diagnostic: &Diagnostic,
) -> bool {
    diagnostic.code == Code::InvalidValue
        && modules::tree(db, project).diagnostics.contains(diagnostic)
}

// Report tree diagnostics for all files before the expansion limits, as in
// the project index. Most edits only need this much of the combined result.
pub(crate) fn definition_diagnostics(db: &dyn Database, project: Project) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut expansion_errors = Vec::new();
    let mut checked_paths = BTreeSet::new();
    let mut file_owners = BTreeMap::new();
    for &file in project.files(db) {
        let part = file_definitions(db, project, file);
        diagnostics.extend_from_slice(&part.definitions.diagnostics);
        expansion_errors.extend_from_slice(&part.expansion_errors);
        for (path, items) in &part.definitions.output {
            for item in items
                .iter()
                .filter(|item| item.emission.as_ref().is_some_and(|e| e.body_only))
            {
                let first = file_owners
                    .entry(output_path_key(path))
                    .or_insert(&item.origin.source);
                if **first != item.origin.source {
                    diagnostics.push(Diagnostic {
                        code: Code::ConflictingOutputName,
                        severity: Severity::Error,
                        location: item.origin.source.clone(),
                        arguments: vec![],
                        scope_source: None,
                        related: vec![(*first).clone()],
                    });
                }
            }
            if !checked_paths.insert(path) {
                continue;
            }
            if let Some(error) = output_conflict(db, project, path, &items[0].origin.source) {
                diagnostics.push(error);
            }
        }
    }
    diagnostics.extend_from_slice(&event_names::names(db, project).diagnostics);
    diagnostics.extend_from_slice(&event_contracts::contracts(db, project).diagnostics);
    diagnostics.extend_from_slice(&target_declarations::declarations(db, project).diagnostics);
    diagnostics.extend(expansion_errors);
    diagnostics.extend_from_slice(&modules::tree(db, project).diagnostics);
    diagnostics
}

#[salsa::tracked(returns(ref))]
pub(crate) fn enum_members(db: &dyn Database, project: Project) -> enums::Members {
    let mut members = enums::Members::new();
    for pattern in &rule_tables(db, project).borrow_dependent().patterns {
        members.insert(pattern.name.into(), BTreeSet::new());
    }
    for &file in project.files(db) {
        let part = file_definitions(db, project, file);
        for (name, values) in &part.definitions.enum_members {
            members
                .get_mut(name)
                .unwrap()
                .extend(values.iter().cloned());
        }
    }
    members
}

#[salsa::tracked(returns(ref))]
pub fn definitions(db: &dyn Database, project: Project) -> Definitions {
    let mut result = Definitions {
        enum_members: enum_members(db, project).clone(),
        diagnostics: definition_diagnostics(db, project),
        ..Default::default()
    };
    let mut sites = HashSet::new();
    for &file in project.files(db) {
        let part = file_definitions(db, project, file);
        result.merge_file_index(&part.definitions);
        sites.extend(&part.sites);
    }
    modules::tree(db, project).order_items(db, project, &mut result);
    // Nested calls can reach the same physical site from different files.
    result.inline.distinct_sites = sites.len();
    result.inline.definitions = result
        .index
        .values()
        .flat_map(|ids| ids.values().flatten())
        .filter(|item| !item.origin.expansion.is_empty())
        .count();
    result
}

impl Definitions {
    fn merge_file_index(&mut self, file: &Self) {
        // Diagnostics and enum members have their own project queries.
        let Self {
            matched_files,
            items,
            index,
            enum_declarations,
            output,
            inline,
            diagnostics: _,
            enum_members: _,
        } = file;
        self.matched_files += matched_files;
        self.items.extend_from_slice(items);
        for (kind, ids) in index {
            let index = self.index.entry(kind.clone()).or_default();
            for (id, items) in ids {
                index
                    .entry(id.clone())
                    .or_default()
                    .extend_from_slice(items);
            }
        }
        for (name, declarations) in enum_declarations {
            self.enum_declarations
                .entry(name.clone())
                .or_default()
                .extend(declarations.iter().cloned());
        }
        for (path, items) in output {
            self.output
                .entry(path.clone())
                .or_default()
                .extend_from_slice(items);
        }
        self.inline.add_calls(inline);
    }

    fn item(
        &mut self,
        map: Option<&Arc<inline::SourceMap>>,
        path: &Path,
        node: &SyntaxNode,
        subtypes: BTreeSet<String>,
        emission: Option<Arc<Emission>>,
    ) -> Arc<Item> {
        let item = Arc::new(Item {
            emission,
            subtypes,
            map: map.cloned(),
            offset: node.text_range().start().into(),
            origin: map.map_or_else(
                || Origin {
                    source: Location {
                        path: path.into(),
                        range: node.text_range().into(),
                    },
                    expansion: Vec::new(),
                },
                |map| map.origin(node.text_range().into()),
            ),
            syntax: node.green().into_owned(),
        });
        self.items.push(item.clone());
        item
    }

    fn insert(&mut self, kind: &RegistryKind, id: String, item: Arc<Item>) {
        self.index
            .entry(kind.name.clone())
            .or_default()
            .entry(id)
            .or_default()
            .push(item);
    }
}

// Subtype filters also identify the owning registry (e.g. country_event).
fn native_keys(kind: &RegistryKind) -> impl Iterator<Item = &str> {
    kind.key_filter
        .iter()
        .chain(
            kind.subtypes
                .values()
                .filter_map(|sub| sub.key_filter.as_ref()),
        )
        .filter(|filter| filter.operator == Operator::Assign)
        .flat_map(|filter| filter.keys.iter().map(String::as_str))
}

fn native_kind<'a>(rules: &'a Rules, key: &str) -> Option<&'a RegistryKind> {
    let mut candidates = rules
        .kinds
        .values()
        .filter(|kind| native_keys(kind).any(|k| k == key));
    let kind = candidates.next()?;
    (candidates.next().is_none() && kind.base_type.is_none()).then_some(kind)
}

fn registry_marker(node: &SyntaxNode, entry: Option<&Entry>) -> Option<SyntaxToken> {
    entry
        .and_then(Entry::marker)
        .and_then(|m| m.name())
        .or_else(|| Function::cast(node.clone())?.keyword())
}

fn augmented_kind<'a>(
    rules: &'a Rules,
    libraries: &[&fields::Index],
    path: &Path,
    node: &SyntaxNode,
    entry: Option<&Entry>,
    spelling: Option<&str>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<&'a RegistryKind> {
    let kinds = &rules.kinds;
    let location = |node: &SyntaxNode| Location {
        path: path.into(),
        range: node.text_range().into(),
    };
    let kind = if let Some(name) = registry_marker(node, entry) {
        let base = name.text().split('.').next().unwrap();
        let Some(kind) = kinds.get(base).or_else(|| {
            kinds
                .get("event")
                .filter(|kind| native_keys(kind).any(|key| key == name.text()))
        }) else {
            let nearest = kinds
                .keys()
                .min_by_key(|candidate| strsim::levenshtein(base, candidate));
            diagnostics.push(Diagnostic {
                code: Code::UnknownKind,
                severity: Severity::Error,
                location: Location {
                    path: path.into(),
                    range: name.text_range().into(),
                },
                arguments: nearest
                    .cloned()
                    .map(Argument::SuggestedKind)
                    .into_iter()
                    .collect(),
                scope_source: None,
                related: vec![],
            });

            return None;
        };
        kind
    } else if entry.and_then(Entry::marker).is_some() {
        return None; // The parser reports a colon without a name.
    } else if let Some(kind) = spelling.and_then(|key| native_kind(rules, key)) {
        kind
    } else if let Some(kind) = kinds.get("on_action")
        && entry
            .and_then(Entry::value)
            .and_then(plain::block)
            .is_some()
        && spelling.is_some_and(|id| on_actions::candidate(rules, libraries, id))
    {
        kind
    } else {
        diagnostics.push(Diagnostic {
            code: Code::MissingRegistryMarker,
            severity: Severity::Error,
            location: location(
                entry
                    .and_then(Entry::key)
                    .as_ref()
                    .map_or(node, |key| key.syntax()),
            ),
            arguments: vec![],
            scope_source: None,
            related: vec![],
        });

        return None;
    };
    Some(kind)
}

/// Return the generated path for a module's localization section (e.g. `l_english`).
/// Returns `None` for unselected files, invalid names or language markers,
/// or a filename longer than 255 bytes including the language suffix.
pub fn localization_output_path(
    db: &dyn Database,
    project: Project,
    file: File,
    language: &str,
) -> Option<PathBuf> {
    let name = &modules::output_name(db, project, file).as_ref()?.stem;
    let directory = language.strip_prefix("l_")?;
    let filename = format!("{name}_{language}.yml");
    if !pdx_localization::LANGUAGES.contains(&language) || filename.len() > 255 {
        return None;
    }
    Some(Path::new("localisation").join(directory).join(filename))
}

fn invalid_marker(path: &Path, range: std::ops::Range<usize>, expected: String) -> Diagnostic {
    Diagnostic {
        code: Code::InvalidRegistryMarker,
        severity: Severity::Error,
        location: Location {
            path: path.into(),
            range,
        },
        arguments: vec![Argument::ExpectedForm(expected)],
        scope_source: None,
        related: vec![],
    }
}

fn flag_declaration(
    entry: &Entry,
    rules: &Rules,
    path: &Path,
    map: Option<&inline::SourceMap>,
) -> Option<FlagDeclaration> {
    let kind = entry.key()?.syntax().text().to_string();
    if !kind.ends_with("_flag")
        || !rules.value_set_names.contains(&kind)
        || entry.marker().is_some()
        || entry.operator()?.syntax().text() != "="
    {
        return None;
    }
    let pdxscript::script::syntax::Value::Scalar(value) = entry.value()? else {
        return None;
    };
    if map.is_some_and(|map| map.overlaps_call(entry.syntax().text_range().into())) {
        return None;
    }
    let range = value.syntax().text_range().into();
    let location = Location {
        path: path.into(),
        range: match map {
            Some(map) => map.original_span(range),
            None => range,
        },
    };
    let spelling = plain::text(value.syntax());
    let name = spelling.split('@').next()?;
    if name.is_empty() {
        return None;
    }
    let range = entry.syntax().text_range().into();
    Some(FlagDeclaration {
        range: match map {
            Some(map) => map.original_span(range),
            None => range,
        },
        kind,
        name: name.into(),
        location,
    })
}

fn augmented(
    result: &mut Definitions,
    rules: &Rules,
    libraries: &[&fields::Index],
    path: &Path,
    output_name: Option<&modules::OutputName>,
    root: pdxscript::script::syntax::Root,
    map: Option<&Arc<inline::SourceMap>>,
) -> (Vec<FlagDeclaration>, Vec<target_declarations::Declaration>) {
    let mut targets = Vec::new();
    let mut flags = Vec::new();
    for node in root.items() {
        let entry = Entry::cast(node.clone());
        if let Some(entry) = &entry {
            if modules::directive(entry, "module") {
                continue;
            }
            if modules::directive(entry, "output_name") {
                let range: std::ops::Range<usize> = node.text_range().into();
                if map.is_some_and(|map| !map.origin(range.clone()).expansion.is_empty()) {
                    result.diagnostics.push(Diagnostic {
                        code: Code::NestedOutputName,
                        severity: Severity::Error,
                        location: Location {
                            path: path.into(),
                            range,
                        },
                        arguments: vec![],
                        scope_source: None,
                        related: vec![],
                    });
                }
                continue;
            }
            if modules::directive(entry, "event_target") {
                match target_declarations::parse(entry, rules, path, map.map(Arc::as_ref)) {
                    Ok(target) => targets.push(target),
                    Err(error) => result.diagnostics.push(*error),
                }
                continue;
            }
            if let Some(flag) = flag_declaration(entry, rules, path, map.map(Arc::as_ref)) {
                flags.push(flag);
                continue;
            }
            if variables::declaration(entry).is_some() {
                result.item(map, path, &node, Default::default(), None);
                continue;
            }
        }
        let function = Function::cast(node.clone());
        let spelling = entry
            .as_ref()
            .and_then(Entry::key)
            .map(|k| plain::text(k.syntax()))
            .or_else(|| Some(function.as_ref()?.name()?.text().to_owned()));
        let kind = augmented_kind(
            rules,
            libraries,
            path,
            &node,
            entry.as_ref(),
            spelling.as_deref(),
            &mut result.diagnostics,
        );
        let (Some(kind), Some(key)) = (kind, spelling) else {
            result.item(map, path, &node, Default::default(), None);
            continue;
        };
        if let Some(entry) = &entry
            && kind.name == "event_namespace"
            && entry.marker().is_none()
            && let Some(value) = entry.value()
            && (!entry.operator().is_some_and(|op| op.syntax().text() == "=")
                || !matches!(value, pdxscript::script::syntax::Value::Scalar(_)))
        {
            result.diagnostics.push(Diagnostic {
                code: Code::InvalidValue,
                severity: Severity::Error,
                location: Location {
                    path: path.into(),
                    range: node.text_range().into(),
                },
                arguments: vec![Argument::ExpectedForm("namespace = name".into())],
                scope_source: None,
                related: vec![],
            });
        }
        let block = entry
            .as_ref()
            .and_then(Entry::value)
            .and_then(plain::block)
            .or_else(|| function.as_ref()?.body());
        let marker = registry_marker(&node, entry.as_ref());
        let plan = if let (Some(map), Some(name)) = (map, &marker)
            && !map.origin(name.text_range().into()).expansion.is_empty()
        {
            // A preserved call expands to plain script in the game. Its template
            // cannot carry an augmented marker or receive a rewritten key.
            Err("a registry marker directly in the module".into())
        } else {
            output::plan(
                kind,
                &key,
                marker.as_ref().map(|m| m.text()),
                block.as_ref(),
            )
        };
        let plan = match plan {
            Ok(plan) => plan,
            Err(expected) => {
                result.diagnostics.push(invalid_marker(
                    path,
                    marker.map_or(node.text_range(), |m| m.text_range()).into(),
                    expected,
                ));
                result.item(map, path, &node, Default::default(), None);
                continue;
            }
        };
        let native_key = plan.key.as_deref().unwrap_or(&key);
        let fields = || {
            plan.name_entry()
                .into_iter()
                .chain(block.iter().flat_map(|b| b.entries()))
        };
        let subtypes = subtypes::classify(rules, kind, native_key, fields());
        let id = plain::id(kind, native_key, fields());
        let item = result.item(map, path, &node, subtypes, Some(Arc::new(plan)));
        if let Some(id) = id {
            result.insert(kind, id, item.clone());
        }
        let Some(output_name) = output_name else {
            continue;
        };
        let stem = if kind.type_per_file {
            &key
        } else {
            &output_name.stem
        };
        if let Some(destination) = output::destination(kind, stem) {
            result.output.entry(destination).or_default().push(item);
        } else {
            result.diagnostics.push(Diagnostic {
                code: Code::InvalidOutputName,
                severity: Severity::Error,
                location: if kind.type_per_file {
                    item.origin_at(0..key.len()).source
                } else {
                    output_name.site.clone()
                },
                arguments: vec![],
                scope_source: None,
                related: vec![],
            });
        }
    }
    (flags, targets)
}

// Expansion determines the destination and the checks. Emit each original
// declaration or top-level call once per destination, without copying its body.
fn preserve_inline_calls(
    result: &mut Definitions,
    path: &Path,
    root: pdxscript::script::syntax::Root,
    map: &inline::SourceMap,
) {
    let originals: BTreeMap<usize, _> = root
        .items()
        .map(|node| (node.text_range().start().into(), node))
        .collect();
    for items in result.output.values_mut() {
        for item in std::mem::take(items) {
            let end = item.offset + usize::from(item.syntax.text_len());
            for (&offset, node) in originals.range(map.original_span(item.offset..end)) {
                // One call can close a declaration and open the next one.
                if let Some(last) = items.last_mut().filter(|last| last.offset == offset) {
                    // A leading variable has no layout. Use the first definition.
                    match (&last.emission, &item.emission) {
                        (None, Some(plan)) => Arc::make_mut(last).emission = Some(plan.clone()),
                        (Some(first), Some(next)) if first.roots != next.roots => {
                            result.diagnostics.push(invalid_marker(
                                path,
                                item.offset..end,
                                "one enclosing block sequence per inline call".into(),
                            ));
                        }
                        _ => {}
                    }
                    continue;
                }
                items.push(Arc::new(Item {
                    origin: Origin {
                        source: Location {
                            path: path.into(),
                            range: node.text_range().into(),
                        },
                        expansion: vec![],
                    },
                    emission: item.emission.clone(),
                    subtypes: item.subtypes.clone(),
                    map: None,
                    offset,
                    syntax: node.green().into_owned(),
                }));
            }
        }
    }
}

/// Declarations grouped by their generated script path.
pub type GeneratedFiles = BTreeMap<PathBuf, Vec<Arc<Item>>>;
