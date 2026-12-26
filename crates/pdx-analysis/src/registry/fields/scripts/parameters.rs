//! Substitutions can occur outside matched fields. Read every body token and
//! use the rule walk's type hints only for whole-token substitutions.
use super::{Hint, Item};
use crate::{Origin, ParameterType, Required};
use pdxscript::script::{
    ItemKind, is_param_name, region_items,
    syntax::{Kind, SyntaxNode},
};
use std::collections::BTreeMap;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Use {
    pub origin: Origin,
    pub hint: Hint,
    pub guard: Guard,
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
    hints: BTreeMap<usize, Hint>,
    sites: BTreeMap<String, Sites>,
    guard: Guard,
}

pub(super) fn collect(
    item: &Item,
    block: &SyntaxNode,
    hints: BTreeMap<usize, Hint>,
) -> BTreeMap<String, Parameter> {
    let mut reader = Reader {
        item,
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
                let test = &text[2..text.len() - 1];
                reader.enter(
                    test.strip_prefix('!').unwrap_or(test),
                    !test.starts_with('!'),
                );
            }
            Kind::RegionEnd => {
                reader.guard.pop();
            }
            Kind::RawText => reader.raw(at, text),
            Kind::Word | Kind::Quoted | Kind::NativeMath if text.contains('$') => {
                let key = token.parent_ancestors().any(|n| n.kind() == Kind::Key);
                reader.word(at, text, key, token.kind() == Kind::NativeMath);
            }
            _ => {}
        }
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

impl Reader<'_> {
    fn enter(&mut self, name: &str, present: bool) {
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
                    self.enter(&name, !negated);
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
        let base = at + usize::from(text.len() != raw.len());
        let mut rest = text;
        while let Some((_, tail)) = rest.split_once('$') {
            let Some((parameter, suffix)) = tail.split_once('$') else {
                break;
            };
            let (name, default) = parameter
                .split_once('|')
                .map_or((parameter, false), |(name, _)| (name, true));
            if !is_param_name(name) {
                rest = tail;
                continue;
            }
            let start = text.len() - tail.len() - 1;
            let end = text.len() - suffix.len();
            rest = suffix;
            let sites = self.sites.entry(name.into()).or_default();
            let Some(mut guard) = reachable(&self.guard) else {
                continue;
            };
            // When testing whether this argument may be missing, its own
            // positive guard is false and its own negative guard is true.
            if !default && !guard.iter().any(|(n, present)| n == name && *present) {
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
                suffix == "?" && matches!(self.hints.get(&at), Some(Hint::Scope(_)));
            let hint = if math {
                Hint::Value(ParameterType::Float)
            } else if start != 0 || (end != text.len() && !optional_scope) {
                Hint::Value(ParameterType::Token)
            } else {
                self.hints.remove(&at).unwrap_or(Hint::Value(if key {
                    ParameterType::Token
                } else {
                    ParameterType::Unknown
                }))
            };
            let range = base + start..base + end;
            let mut origin = self.item.origin_at(range.clone());
            if let Some(argument) = self.item.map.as_ref().and_then(|map| {
                map.argument(self.item.offset + range.start..self.item.offset + range.end)
            }) {
                origin.source = argument;
            }
            guard.retain(|(n, _)| n != name);
            sites.uses.push(Use {
                origin,
                hint,
                guard,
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
