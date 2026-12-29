//! Scripted variables are resolved in the expanded file, independently of which
//! registry rules cover a use. Only the form of a global can cross a project boundary.
mod math;

use super::{file_definitions, inline};
use crate::{
    Argument, Code, Diagnostic, File, Location, Origin, Project, ReferenceFamily,
    ResolvedReference, Severity,
};
use pdxscript::script::syntax::{Entry, Kind, Root, Scalar, Value};
use salsa::Database;
#[cfg(feature = "vanilla-cache")]
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    path::Path,
    sync::Arc,
};

const KIND: &str = "scripted_variable";

/// The information a library may supply about a scripted variable.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VariableForm {
    /// An integer literal.
    Int,
    /// A non-integer numeric spelling.
    Float,
    /// A nonnumeric scalar.
    Other,
}

impl VariableForm {
    pub(super) fn of(text: &str) -> Self {
        if text.parse::<i64>().is_ok() {
            Self::Int
        } else if text.parse::<f64>().is_ok_and(f64::is_finite) {
            Self::Float
        } else {
            Self::Other
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Resolved {
    Literal(String),
    Form(VariableForm),
    // Numeric, but the available operands do not establish whether it is integral.
    Number,
    Deferred,
    Invalid,
}

impl Resolved {
    fn form(&self) -> Option<VariableForm> {
        match self {
            Self::Literal(text) => Some(VariableForm::of(text)),
            Self::Form(form) => Some(*form),
            Self::Number | Self::Deferred | Self::Invalid => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Expression {
    start: usize,
    text: String,
}

impl Expression {
    fn evaluate(&self, mut lookup: impl FnMut(&str, Range<usize>) -> Resolved) -> Resolved {
        let text = self.text.as_str();
        if let Some(body) = text
            .strip_prefix("@[")
            .or_else(|| text.strip_prefix(r"@\["))
        {
            let start = self.start + text.len() - body.len();
            let Some(body) = body.strip_suffix(']') else {
                return Resolved::Deferred;
            };
            return math::evaluate(body, start, lookup);
        }
        if text.contains('$') {
            return Resolved::Deferred;
        }
        match text.strip_prefix('@') {
            Some(name) if !name.is_empty() => lookup(name, self.start + 1..self.start + text.len()),
            _ => Resolved::Literal(text.trim_matches('"').to_owned()),
        }
    }
}

/// The result of a math expression that uses only numbers.
pub(super) fn constant_math(text: &str) -> Option<String> {
    let expression = Expression {
        start: 0,
        text: text.into(),
    };
    match expression.evaluate(|_, _| Resolved::Deferred) {
        Resolved::Literal(number) => Some(number),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Declaration {
    name_start: usize,
    value: Expression,
    block: Option<Range<usize>>,
    region: Option<Range<usize>>,
}

type Declarations = BTreeMap<String, Vec<Declaration>>;
type Key<'a> = (&'a str, usize);

// A nested inline declaration belongs to its enclosing block. A root
// declaration is visible throughout the file, including other output kinds.
fn visible<'a>(declarations: &'a Declarations, name: &str, at: usize) -> Option<Key<'a>> {
    let (name, entries) = declarations.get_key_value(name)?;
    let mut candidates = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.block.as_ref().is_none_or(|block| block.contains(&at)));
    // Repeated calls can introduce different values under the same name.
    let (index, _) = candidates
        .clone()
        .rev()
        .find(|(_, d)| d.value.start < at)
        .or_else(|| candidates.next())?;
    Some((name, index))
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct FileVariables {
    declarations: Declarations,
    uses: Vec<Expression>,
    map: Option<Arc<inline::SourceMap>>,
    pub(super) enclosing: Option<Arc<FileVariables>>,
}

pub(super) fn is_global_file(path: &Path) -> bool {
    path.starts_with("common/scripted_variables")
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
}

pub(super) fn declaration(entry: &Entry) -> Option<Scalar> {
    let key = entry.key()?.syntax().first_token()?;
    if key.kind() != Kind::Word
        || !key.text().starts_with('@')
        || key.text().len() == 1
        || key.text().contains('$')
        || entry.marker().is_some()
        || entry.operator()?.syntax().text() != "="
    {
        return None;
    }
    match entry.value()? {
        Value::Scalar(value) => Some(value),
        _ => None,
    }
}

pub(super) fn collect(root: Root, map: Option<&Arc<inline::SourceMap>>) -> FileVariables {
    let mut variables = FileVariables::default();
    for token in root
        .syntax()
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
    {
        if !matches!(token.kind(), Kind::Word | Kind::NativeMath) || !token.text().starts_with('@')
        {
            continue;
        }
        let Some(parent) = token.parent().and_then(|node| node.parent()) else {
            continue;
        };
        let start = usize::from(token.text_range().start());
        if parent.kind() != Kind::Key {
            variables.uses.push(Expression {
                start,
                text: token.text().into(),
            });
            continue;
        }
        let Some(entry) = parent.parent().and_then(Entry::cast) else {
            continue;
        };
        let Some(value) = declaration(&entry) else {
            continue;
        };
        // A selected region is already spliced into the caller. Until selection
        // its declarations are only certain inside the region itself.
        let region = entry
            .syntax()
            .parent()
            .filter(|n| n.kind() == Kind::Region)
            .map(|node| node.text_range().into());
        let block = entry
            .syntax()
            .ancestors()
            .find(|n| n.kind() == Kind::Block)
            .map(|node| node.text_range().into());
        let declaration = Declaration {
            name_start: start + 1,
            block,
            region,
            value: Expression {
                start: value.syntax().text_range().start().into(),
                text: value.syntax().to_string(),
            },
        };
        variables
            .declarations
            .entry(token.text()[1..].into())
            .or_default()
            .push(declaration);
    }
    variables.map = map.cloned();
    variables
}

/// Names reserved when generating a fresh variable name, including file locals and libraries.
/// This union is not a visibility scope.
pub fn scripted_variable_names(
    db: &dyn Database,
    project: Project,
) -> impl Iterator<Item = &String> + Clone {
    project
        .files(db)
        .iter()
        .flat_map(move |&file| {
            file_definitions(db, project, file)
                .variables
                .declarations
                .keys()
        })
        .chain(
            project
                .libraries(db)
                .flat_map(|facts| facts.scripted_variables.keys()),
        )
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Globals {
    pub(super) values: BTreeMap<String, Resolved>,
    vanilla_only: BTreeSet<String>,
    pub(crate) exported: BTreeMap<String, Option<VariableForm>>,
}

#[salsa::tracked(returns(ref))]
pub(crate) fn globals(db: &dyn Database, project: Project) -> Globals {
    let mut globals = Globals::default();
    for (_, facts) in project.dependencies(db) {
        for (name, &form) in &facts.scripted_variables {
            // Conflicting dependencies still supply the name, regardless of their order.
            let value = form.map_or(Resolved::Deferred, Resolved::Form);
            globals
                .values
                .entry(name.clone())
                .and_modify(|old| {
                    if *old != value {
                        *old = Resolved::Deferred;
                    }
                })
                .or_insert(value);
        }
    }
    if let Some(vanilla) = project.vanilla(db) {
        for (name, &form) in &vanilla.scripted_variables {
            if globals
                .values
                .insert(
                    name.clone(),
                    form.map_or(Resolved::Deferred, Resolved::Form),
                )
                .is_none()
            {
                globals.vanilla_only.insert(name.clone());
            }
        }
    }

    let mut declarations = Declarations::new();
    for &file in project.files(db) {
        if is_global_file(file.path(db)) {
            let variables = &file_definitions(db, project, file).variables;
            for (name, entries) in &variables.declarations {
                if let Some(global) = entries
                    .iter()
                    .rev()
                    .find(|d| d.block.is_none() && d.region.is_none())
                {
                    declarations.insert(name.clone(), vec![global.clone()]);
                }
            }
        }
    }
    // Resolve global initializers before a caller can shadow their operands.
    let mut resolver = Resolver::new(&declarations, &globals.values);
    let mut own = BTreeMap::new();
    for name in declarations.keys() {
        let value = resolver.lookup(name, usize::MAX).unwrap();
        globals.vanilla_only.remove(name);
        globals.exported.insert(name.clone(), value.form());
        own.insert(name.clone(), value);
    }
    globals.values.extend(own);
    globals
}

struct Resolver<'a> {
    declarations: &'a Declarations,
    globals: &'a BTreeMap<String, Resolved>,
    caller: Option<(Box<Resolver<'a>>, usize)>,
    // An entry without a result is on the current path. A back edge is a cycle.
    cache: BTreeMap<Key<'a>, Option<Resolved>>,
}

enum Binding<'a> {
    Local(Key<'a>),
    Value(Option<Resolved>),
}

impl<'a> Resolver<'a> {
    fn new(declarations: &'a Declarations, globals: &'a BTreeMap<String, Resolved>) -> Self {
        Self {
            declarations,
            globals,
            caller: None,
            cache: BTreeMap::new(),
        }
    }

    fn scopes(&self, at: usize) -> impl Iterator<Item = (&'a Declarations, usize)> {
        std::iter::successors(Some((self, at)), |(scope, _)| {
            scope
                .caller
                .as_ref()
                .map(|(caller, pos)| (caller.as_ref(), *pos))
        })
        .map(|(scope, pos)| (scope.declarations, pos))
    }

    fn binding(&mut self, name: &str, at: usize) -> Binding<'a> {
        let Some(key) = visible(self.declarations, name, at) else {
            return Binding::Value(match &mut self.caller {
                Some((caller, pos)) => caller.lookup(name, *pos),
                None => self.globals.get(name).cloned(),
            });
        };
        let declaration = &self.declarations[key.0][key.1];
        if declaration
            .region
            .as_ref()
            .is_some_and(|region| !region.contains(&at))
        {
            return Binding::Value(Some(Resolved::Deferred));
        }
        Binding::Local(key)
    }

    fn lookup(&mut self, name: &str, at: usize) -> Option<Resolved> {
        let root = match self.binding(name, at) {
            Binding::Local(key) => key,
            Binding::Value(value) => return value,
        };
        if let Some(value) = self.cache.get(&root) {
            return value.clone();
        }
        // Evaluate dependencies first without putting an alias chain on the call stack.
        let mut stack = vec![root];
        let mut cycle = false;
        let mut provisional = Vec::new();
        while let Some(key) = stack.pop() {
            if matches!(self.cache.get(&key), Some(Some(_))) {
                continue;
            }
            self.cache.insert(key, None);
            let expression = &self.declarations[key.0][key.1].value;
            let mut dependencies = Vec::new();
            let result = expression.evaluate(|id, _| {
                let dependency = match self.binding(id, expression.start) {
                    Binding::Local(key) => key,
                    Binding::Value(value) => return value.unwrap_or(Resolved::Deferred),
                };
                match self.cache.get(&dependency) {
                    Some(Some(value)) => value.clone(),
                    Some(None) => {
                        cycle = true;
                        Resolved::Deferred
                    }
                    None => {
                        dependencies.push(dependency);
                        Resolved::Deferred
                    }
                }
            });
            if dependencies.is_empty() {
                // A deferred back edge can still turn out to lead to invalid
                // arithmetic. Let its dependents see the error on their next use.
                if cycle && result == Resolved::Deferred {
                    provisional.push(key);
                } else if cycle && result == Resolved::Invalid {
                    for pending in provisional.drain(..) {
                        self.cache.remove(&pending);
                    }
                }
                self.cache.insert(key, Some(result));
            } else {
                stack.push(key);
                stack.extend(dependencies);
            }
        }
        self.cache[&root].clone()
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Report {
    pub diagnostics: Vec<Diagnostic>,
    pub vanilla_only: usize,
}

pub(super) type Values = BTreeMap<usize, Resolved>;

pub(super) enum Check<'a> {
    FormsOnly,
    Diagnostics(&'a mut Report),
    Mutations(&'a mut Vec<ResolvedReference>),
}

impl FileVariables {
    // Follow the same bindings as the checker, including initializer dependencies
    // and names inside native math. Never split a preserved inline call.
    pub(super) fn plan_locals(
        &self,
        db: &dyn Database,
        project: Project,
        result: &mut super::Definitions,
    ) {
        if self.declarations.is_empty() {
            return;
        }
        let locals: Vec<_> = result
            .items
            .iter()
            .filter(|item| {
                Entry::cast(item.syntax())
                    .as_ref()
                    .and_then(declaration)
                    .is_some()
            })
            .collect();
        if locals.is_empty() {
            return;
        }
        for items in result.output.values_mut() {
            // Substitution can consume a variable before expansion. Quoted
            // script is parsed later with its caller's bindings.
            if self.map.is_some()
                || items.iter().any(|item| {
                    item.syntax()
                        .descendants_with_tokens()
                        .filter_map(|e| e.into_token())
                        .any(|token| token.kind() == Kind::Quoted && token.text().contains('@'))
                })
            {
                items.extend(locals.iter().map(|item| Arc::clone(item)));
                items.sort_by_key(|item| item.offset);
                continue;
            }
            // A fresh resolver per destination visits exactly its local
            // dependencies, including computed names such as tier@level.
            let mut resolver = Resolver::new(&self.declarations, &globals(db, project).values);
            for item in items.iter() {
                let start = self.uses.partition_point(|expr| expr.start < item.offset);
                let end = item.offset + usize::from(item.syntax.text_len());
                for expr in self.uses[start..]
                    .iter()
                    .take_while(|expr| expr.start < end)
                {
                    expr.evaluate(|name, _| {
                        resolver
                            .lookup(name, expr.start)
                            .unwrap_or(Resolved::Deferred)
                    });
                }
            }
            let needed: BTreeSet<_> = resolver
                .cache
                .keys()
                .map(|&(key, index)| self.declarations[key][index].name_start)
                .collect();
            items.extend(
                locals
                    .iter()
                    .filter(|item| needed.contains(&(item.offset + 1)))
                    .map(|item| Arc::clone(item)),
            );
            items.sort_by_key(|item| item.offset);
        }
    }

    pub(super) fn visit_declarations(
        &self,
        path: &Path,
        mut visit: impl FnMut(&str, Location, Location),
    ) {
        for (name, declarations) in &self.declarations {
            for d in declarations {
                if d.region.is_some() {
                    continue;
                }
                let start = d.name_start - 1;
                let end = d.value.start + d.value.text.len();
                let selection = self.origin(path, start..d.name_start + name.len()).source;
                visit(name, selection, self.origin(path, start..end).source);
            }
        }
    }

    fn origin(&self, path: &Path, range: Range<usize>) -> Origin {
        if let Some(map) = &self.map {
            return map.origin(range);
        }
        Origin {
            source: Location {
                path: path.into(),
                range,
            },
            expansion: vec![],
        }
    }

    pub(super) fn resolve(
        &self,
        db: &dyn Database,
        project: Project,
        file: File,
        mut check: Check<'_>,
    ) -> Values {
        let path = file.path(db);
        if let Check::Mutations(sites) = &mut check
            && self.map.is_some()
        {
            // An argument used in both a declaration and a read is not an isolated edit.
            for (name, declarations) in &self.declarations {
                for d in declarations {
                    let origin = self.origin(path, d.name_start..d.name_start + name.len());
                    if !origin.expansion.is_empty() {
                        sites.push(ResolvedReference {
                            family: ReferenceFamily::ScriptedVariableDeclaration,
                            expected: KIND.into(),
                            id: name.clone(),
                            origin,
                        });
                    }
                }
            }
        }
        let mut values = Values::new();
        if self.uses.is_empty() {
            return values;
        }
        let globals = globals(db, project);
        let mut resolver = Resolver::new(&self.declarations, &globals.values);
        // Each quote inherits bindings visible at its own call site. Keep
        // a separate cache so an initializer resolves in its declaring scope.
        let mut scope = &mut resolver;
        let mut current = self;
        while let Some(at) = current.map.as_ref().and_then(|map| map.argument_start()) {
            current = current
                .enclosing
                .as_deref()
                .unwrap_or_else(|| &file_definitions(db, project, file).variables);
            let caller = Resolver::new(&current.declarations, &globals.values);
            scope = &mut scope.caller.insert((Box::new(caller), at)).0;
        }
        for expression in &self.uses {
            let at = expression.start;
            let value = expression.evaluate(|name, range| {
                let value = resolver.lookup(name, at);
                match (&mut check, &value) {
                    (Check::Mutations(sites), Some(_)) => {
                        sites.push(ResolvedReference {
                            family: ReferenceFamily::ScriptedVariable,
                            expected: KIND.into(),
                            id: name.into(),
                            origin: self.origin(path, range),
                        });
                    }
                    (Check::Diagnostics(report), None) => {
                        let locals = resolver.scopes(at).flat_map(|(decls, pos)| {
                            decls
                                .keys()
                                .filter(move |id| visible(decls, id, pos).is_some())
                        });
                        let candidates = locals.chain(globals.values.keys());
                        let argument = self
                            .map
                            .as_ref()
                            .and_then(|map| map.argument(range.clone()));
                        let mut problem = missing(name, self.origin(path, range), candidates);
                        problem.related.extend(argument);
                        report.diagnostics.push(problem);
                    }
                    (Check::Diagnostics(report), Some(_))
                        if globals.vanilla_only.contains(name)
                            && resolver
                                .scopes(at)
                                .all(|(decls, pos)| visible(decls, name, pos).is_none()) =>
                    {
                        report.vanilla_only += 1
                    }
                    _ => {}
                }
                value.unwrap_or(Resolved::Deferred)
            });
            values.insert(at, value);
        }
        values
    }
}

fn missing<'a>(
    name: &str,
    origin: Origin,
    candidates: impl Iterator<Item = &'a String>,
) -> Diagnostic {
    let mut arguments = vec![
        Argument::Id(name.into()),
        Argument::ExpectedKind(KIND.into()),
    ];
    if let Some(suggestion) = crate::suggestions::nearest(name, candidates) {
        arguments.push(Argument::SuggestedId(suggestion.clone()));
    }
    let mut diagnostic = Diagnostic {
        location: origin.source.clone(),
        code: Code::UnknownReference,
        severity: Severity::Error,
        arguments,
        scope_source: None,
        related: vec![],
    };
    inline::locate(&mut diagnostic, origin);
    diagnostic
}
