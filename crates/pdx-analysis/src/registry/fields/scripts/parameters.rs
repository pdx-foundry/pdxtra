//! Substitutions can occur outside matched fields. Read every body token and
//! use the rule walk's type hints only for whole-token substitutions.
use super::{Hint, Item, declaration::Declaration, plain};
use crate::{Code, NamePart, NamePattern, Origin, ParameterType, RegionTest, Required};
use pdxscript::script::{
    ItemKind, region_items,
    syntax::{Entry, Kind, SyntaxNode, Value},
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Use {
    pub origin: Origin,
    pub hint: Hint,
    pub guard: Guard,
    pub guarded_by_self: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Parameter {
    pub required: Required,
    pub uses: Vec<Use>,
}

type Guard = Vec<(String, bool)>;

#[derive(Default)]
struct Sites {
    required: Vec<Guard>,
    uses: Vec<Use>,
}

struct Reader<'a> {
    item: &'a Item,
    declaration: Option<&'a mut Declaration>,
    hints: BTreeMap<usize, Hint>,
    sites: BTreeMap<String, Sites>,
    guard: Guard,
}

pub(super) fn collect(
    item: &Item,
    block: &SyntaxNode,
    hints: BTreeMap<usize, Hint>,
    inline_text: &std::collections::HashSet<crate::Location>,
    declaration: Option<&mut Declaration>,
) -> BTreeMap<String, Parameter> {
    let mut reader = Reader {
        item,
        declaration,
        hints,
        sites: BTreeMap::new(),
        guard: Vec::new(),
    };
    for token in block
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
    {
        let text = token.text();
        let at = token.text_range().start().into();
        match token.kind() {
            Kind::RegionOpen => {
                let (name, enabled) = region_test(text);
                reader.enter(name, enabled, at);
            }
            Kind::RegionEnd => {
                reader.guard.pop();
            }
            Kind::RawText => reader.raw(at, text),
            Kind::Word | Kind::Quoted | Kind::NativeMath if text.contains('$') => {
                if token.kind() == Kind::Quoted
                    && !inline_text.is_empty()
                    && inline_text.contains(&item.origin_at(token.text_range().into()).source)
                {
                    continue;
                }
                let key = token.parent_ancestors().any(|n| n.kind() == Kind::Key);
                reader.word(at, text, key, token.kind() == Kind::NativeMath);
            }
            _ => {}
        }
    }
    if let Some(declaration) = reader.declaration {
        for (name, parameter) in &declaration.parameters {
            if !reader.sites.contains_key(name) {
                declaration.diagnostics.push(crate::Diagnostic {
                    code: Code::UnusedParameter,
                    severity: crate::Severity::Warning,
                    location: parameter.location.clone(),
                    arguments: vec![crate::Argument::Id(name.clone())],
                    related: vec![],
                    scope_source: None,
                });
                reader.sites.insert(name.clone(), Sites::default());
            }
        }
        reader
            .sites
            .retain(|name, _| declaration.parameters.contains_key(name));
    }
    reader
        .sites
        .into_iter()
        .map(|(name, sites)| {
            (
                name,
                Parameter {
                    required: required(sites.required),
                    uses: sites.uses,
                },
            )
        })
        .collect()
}

fn region_test(text: &str) -> (&str, bool) {
    let test = &text[2..text.len() - 1];
    (
        test.strip_prefix('!').unwrap_or(test),
        !test.starts_with('!'),
    )
}

// Use the tests themselves rather than the position of a region. Two
// separate regions with the same condition are active together.
pub(super) fn argument_guard(entry: &SyntaxNode) -> Option<BTreeMap<String, RegionTest>> {
    tests(
        entry
            .ancestors()
            .skip(1)
            .take_while(|n| n.kind() == Kind::Region),
    )
}

pub(super) fn body_guard(node: &SyntaxNode) -> Option<BTreeMap<String, RegionTest>> {
    tests(node.ancestors().filter(|n| n.kind() == Kind::Region))
}

fn tests(regions: impl Iterator<Item = SyntaxNode>) -> Option<BTreeMap<String, RegionTest>> {
    let mut tests = BTreeMap::new();
    for region in regions {
        let token = region.first_token()?;
        if token.kind() != Kind::RegionOpen {
            return None;
        }
        let (name, positive) = region_test(token.text());
        let enabled = RegionTest::direct(positive);
        if tests
            .insert(name.to_string(), enabled)
            .is_some_and(|earlier| earlier != enabled)
        {
            return None;
        }
    }
    Some(tests)
}

// Guards inside a callee refer to the callee's parameter names. Translate
// them while following a forwarded argument, before exporting any facts.
#[derive(Debug, PartialEq, Eq)]
enum Binding {
    Literal(bool),
    Forwarded {
        input: String,
        fallback: Option<bool>,
    },
    Unknown,
}

impl Binding {
    fn from_pattern(pattern: &NamePattern) -> Self {
        if !pattern.when.is_empty() {
            return Self::Unknown;
        }
        match &pattern.parts[..] {
            [NamePart::Literal(value)] => Self::Literal(!value.eq_ignore_ascii_case("no")),
            [NamePart::Parameter { name, fallback }] => Self::Forwarded {
                input: name.clone(),
                fallback: fallback.as_ref().map(|v| !v.eq_ignore_ascii_case("no")),
            },
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::registry::fields) struct Bindings {
    values: BTreeMap<String, Binding>,
    pub(super) patterns: BTreeMap<String, NamePattern>,
    pub(super) regions: BTreeSet<BTreeMap<String, RegionTest>>,
    dynamic: bool,
}

impl Bindings {
    pub(super) fn from_names(patterns: &BTreeMap<String, NamePattern>) -> Self {
        let values = patterns
            .iter()
            .map(|(name, pattern)| (name.clone(), Binding::from_pattern(pattern)))
            .collect();
        Self {
            values,
            patterns: patterns.clone(),
            ..Self::default()
        }
    }

    // A region test needs the truth of its input, never an unrelated
    // literal or a block that happened to supply that input.
    pub(super) fn tests(&self) -> impl Iterator<Item = (&String, NamePattern)> {
        self.values.iter().filter_map(|(name, binding)| {
            let part = match binding {
                Binding::Forwarded { input: name, .. } => NamePart::Parameter {
                    name: name.clone(),
                    fallback: None,
                },
                Binding::Literal(enabled) => {
                    NamePart::Literal(if *enabled { "yes" } else { "no" }.into())
                }
                Binding::Unknown => return None,
            };
            Some((
                name,
                NamePattern {
                    parts: vec![part],
                    when: BTreeMap::new(),
                    commands: BTreeMap::new(),
                },
            ))
        })
    }

    pub fn of(entry: &Entry) -> Self {
        Self::in_region(entry, &BTreeMap::new(), None)
    }

    pub(super) fn in_region(
        entry: &Entry,
        tests: &BTreeMap<String, RegionTest>,
        declaration: Option<&Declaration>,
    ) -> Self {
        let mut bindings = Self::default();
        let Some(block) = entry.value().and_then(plain::block) else {
            return bindings;
        };
        super::argument_nodes(block.syntax(), |node| {
            let Some(entry) = Entry::cast(node) else {
                bindings.dynamic = true;
                return;
            };
            let Some(mut guard) = argument_guard(entry.syntax()) else {
                return;
            };
            if guard
                .iter()
                .any(|(k, v)| tests.get(k).is_some_and(|t| t != v))
            {
                return;
            }
            guard.retain(|key, _| !tests.contains_key(key));
            if !guard.is_empty() {
                bindings.regions.insert(guard.clone());
            }
            let Some(key) = entry.key() else { return };
            let name = plain::text(key.syntax());
            if name == "inline_script" || name.contains('$') {
                bindings.dynamic = true;
                return;
            }
            let value = if let Some(Value::Scalar(value)) = entry.value() {
                let text = plain::text(value.syntax());
                if let Some(mut pattern) = NamePattern::parse(&text) {
                    if let Some(declaration) = declaration {
                        declaration.apply_defaults(&mut pattern);
                    }
                    pattern.when = guard.clone();
                    let binding = Binding::from_pattern(&pattern);
                    bindings.patterns.insert(name.clone(), pattern);
                    binding
                } else if !guard.is_empty() || super::super::values::deferred(&text) {
                    Binding::Unknown
                } else {
                    Binding::Literal(!text.eq_ignore_ascii_case("no"))
                }
            } else if guard.is_empty() {
                Binding::Literal(true)
            } else {
                Binding::Unknown
            };
            bindings
                .values
                .entry(name.clone())
                .and_modify(|v| {
                    *v = Binding::Unknown;
                    bindings.patterns.remove(&name);
                })
                .or_insert(value);
        });
        bindings
    }

    pub(super) fn parts(&self, name: &str, fallback: &Option<String>) -> Option<Vec<NamePart>> {
        if let Some(pattern) = self.patterns.get(name) {
            return Some(pattern.parts.clone());
        }
        if self.dynamic || self.values.contains_key(name) {
            return None;
        }
        Some(vec![NamePart::Default(fallback.clone()?)])
    }

    pub fn translate(
        &self,
        inner: &BTreeMap<String, RegionTest>,
        mut outer: BTreeMap<String, RegionTest>,
    ) -> Option<BTreeMap<String, RegionTest>> {
        for (name, &expected) in inner {
            match self.values.get(name) {
                Some(Binding::Forwarded { input, fallback }) => {
                    // A fallback supplies a value to the inner call only on
                    // omission. An explicit no always passes through unchanged.
                    let mut test = expected;
                    if let Some(value) = fallback {
                        test.omitted = expected.supplied == Some(*value);
                        if !test.omitted && test.supplied.is_none() {
                            return None;
                        }
                    }
                    if let Some(prior) = outer.get(input) {
                        test = test.intersect(*prior)?;
                    }
                    outer.insert(input.clone(), test);
                }
                Some(Binding::Literal(value)) if expected.supplied == Some(*value) => {}
                None if !self.dynamic && expected.omitted => {}
                _ => return None,
            }
        }
        Some(outer)
    }
}

impl Reader<'_> {
    fn enter(&mut self, name: &str, present: bool, at: usize) {
        if let Some(declaration) = &mut self.declaration {
            let start = at + 2 + usize::from(!present);
            let origin = self.item.origin_at(start..start + name.len());
            match declaration.parameters.get(name) {
                None => declaration.report(name, Code::UndeclaredParameter, origin),
                Some(p) if present && p.default.is_some() => {
                    declaration.report(name, Code::HiddenParameterDefault, origin)
                }
                _ => {}
            }
        }
        self.sites.entry(name.into()).or_default();
        self.guard.push((name.into(), present));
    }

    // Unbalanced regions can span braces. The parser can still recover
    // substitutions and nested guards without inventing field rules.
    fn raw(&mut self, start: usize, text: &str) {
        let mut work = vec![(start, text, self.guard.clone())];
        let outer = self.guard.clone();
        while let Some((at, text, guard)) = work.pop() {
            self.guard = guard;
            let Ok(items) = region_items(text, "") else {
                continue;
            };
            for item in items {
                let Some(span) = item.span else { continue };
                let word = &text[span.start..span.end];
                if let ItemKind::ParamText {
                    name,
                    negated,
                    text: body,
                } = item.kind
                {
                    self.enter(&name, !negated, at + span.start);
                    let open = span.end - 1 - body.len();
                    work.push((at + open, &text[open..span.end - 1], self.guard.clone()));
                    self.guard.pop();
                } else if word.contains('$') {
                    self.word(at + span.start, word, false, false);
                }
            }
        }
        self.guard = outer;
    }

    fn word(&mut self, at: usize, raw: &str, key: bool, math: bool) {
        let text = raw
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(raw);
        let quoted = text.len() != raw.len();
        let base = at + usize::from(quoted);
        for (span, name, default) in crate::script_substitutions(text) {
            let start = span.start;
            let end = span.end;
            let range = base + start..base + end;
            let absolute = self.item.offset + range.start..self.item.offset + range.end;
            if self
                .item
                .map
                .as_ref()
                .is_some_and(|m| m.deferred_argument(absolute.clone()))
            {
                continue;
            }
            if let Some(declaration) = &mut self.declaration {
                declaration.substitution(name, default, self.item, range.clone());
            }
            let sites = self.sites.entry(name.into()).or_default();
            let Some(mut guard) = reachable(&self.guard) else {
                continue;
            };
            // When testing whether this argument may be missing, its own
            // positive guard is false and its own negative guard is true.
            if default.is_none() && !guard.iter().any(|(n, present)| n == name && *present) {
                if let Some(declaration) = &mut self.declaration
                    && declaration
                        .parameters
                        .get(name)
                        .is_some_and(|p| p.optional && p.default.is_none())
                {
                    declaration.report(
                        name,
                        Code::UnsafeOptionalParameter,
                        self.item.origin_at(range.clone()),
                    );
                }
                sites
                    .required
                    .push(guard.iter().filter(|(n, _)| n != name).cloned().collect());
            }
            // A negative test of this parameter can only select its fallback,
            // so the field says nothing about the type of a supplied argument.
            if guard.iter().any(|(n, present)| n == name && !present) {
                continue;
            }
            // A trailing '?' makes a scope link optional. It is not a
            // fragment of the name supplied for the whole selector.
            let optional_scope =
                &text[end..] == "?" && matches!(self.hints.get(&at), Some(Hint::Scope(..)));
            let hint = if math {
                Hint::Value(ParameterType::Float)
            } else if start != 0 || (end != text.len() && !optional_scope) {
                Hint::Value(if quoted {
                    ParameterType::String
                } else {
                    ParameterType::Token
                })
            } else {
                self.hints.remove(&at).unwrap_or(Hint::Value(if key {
                    ParameterType::Token
                } else {
                    ParameterType::Unknown
                }))
            };
            let mut origin = self.item.origin_at(range);
            if let Some(argument) = self
                .item
                .map
                .as_ref()
                .and_then(|map| map.argument(absolute))
            {
                origin.source = argument;
            }
            let guarded_by_self = guard.iter().any(|(n, _)| n == name);
            guard.retain(|(n, _)| n != name);
            sites.uses.push(Use {
                origin,
                hint,
                guard,
                guarded_by_self,
            });
        }
    }
}

fn reachable(tests: &Guard) -> Option<Guard> {
    let mut guard = Vec::new();
    for test in tests {
        if guard.contains(test) {
            continue;
        }
        if guard.iter().any(|(name, _)| name == &test.0) {
            return None;
        }
        guard.push(test.clone());
    }
    Some(guard)
}

// In A or (!A and B), the test for !A is redundant: A or B suffices.
fn covered_test(guard: &Guard, other: &Guard) -> Option<usize> {
    let mut extra = other.iter().filter(|test| !guard.contains(test));
    let (name, present) = extra.next()?;
    if extra.next().is_some() {
        return None;
    }
    guard.iter().position(|(n, p)| name == n && p != present)
}

fn simplify(terms: &mut Vec<Guard>) -> bool {
    for (i, guard) in terms.iter().enumerate() {
        for (j, other) in terms.iter().enumerate() {
            if i == j {
                continue;
            }
            if other.iter().all(|test| guard.contains(test)) {
                terms.remove(i);
                return true;
            }
            if let Some(index) = covered_test(guard, other) {
                terms[i].remove(index);
                return true;
            }
        }
    }
    false
}

fn required(mut terms: Vec<Guard>) -> Required {
    while !terms.iter().any(Vec::is_empty) && simplify(&mut terms) {}
    if terms.iter().any(Vec::is_empty) {
        return Required::Always;
    }
    let mut any = Vec::new();
    for guard in terms {
        let mut all: Vec<_> = guard
            .into_iter()
            .map(|(name, present)| {
                if present {
                    Required::Present(name)
                } else {
                    Required::Absent(name)
                }
            })
            .collect();
        any.push(if all.len() == 1 {
            all.pop().unwrap()
        } else {
            Required::All(all)
        });
    }
    match any.len() {
        0 => Required::Never,
        1 => any.pop().unwrap(),
        _ => Required::Any(any),
    }
}
