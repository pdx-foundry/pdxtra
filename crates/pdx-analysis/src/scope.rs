//! Scope syntax, link typing and block contexts.
use pdx_rules::{Link, RuleOption, RuleSource, ScopeTables};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ScopeType {
    Types(BTreeSet<String>),
    Any,
    #[default]
    Unknown,
}

impl ScopeType {
    pub fn single(name: &str) -> Self {
        Self::Types(BTreeSet::from([name.to_owned()]))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct InvalidInput {
    pub link: String,
    pub input: ScopeType,
}

#[derive(Debug)]
pub enum Step<'a> {
    This,
    Root,
    Prev(usize),
    From(usize),
    EventTarget,
    Link(&'a str, &'a Link),
}

pub fn parse<'a>(tables: &'a ScopeTables, text: &str) -> Option<Vec<Step<'a>>> {
    let folded = text.to_ascii_lowercase();
    let text = folded.strip_prefix("hidden:").unwrap_or(&folded);
    let text = text.strip_suffix('?').unwrap_or(text);
    let mut steps = Vec::new();
    for part in text.split('.') {
        let step = match part {
            "" => return None,
            "this" => Step::This,
            "root" => Step::Root,
            s if s.trim_start_matches("prev").is_empty() => Step::Prev(s.len() / 4),
            s if s.trim_start_matches("from").is_empty() => Step::From(s.len() / 4),
            // The shared plugin core supplies this prefix separately from the game.
            s if s
                .strip_prefix("event_target:")
                .is_some_and(|id| !id.is_empty()) =>
            {
                Step::EventTarget
            }
            _ => {
                let key = tables.prefixed_link(part).unwrap_or(part);
                let (name, link) = tables.links.get_key_value(key)?;
                Step::Link(name, link)
            }
        };
        match (steps.last_mut(), step) {
            (Some(Step::From(depth)), Step::From(n)) | (Some(Step::Prev(depth)), Step::Prev(n)) => {
                *depth += n
            }
            (_, step) => steps.push(step),
        }
    }
    Some(steps)
}

/// The caller supplies the start type for the leading selector. A later
/// selector that needs the scope stack cannot be typed without context.
pub fn resolve(
    tables: &ScopeTables,
    steps: &[Step<'_>],
    start: ScopeType,
) -> Result<ScopeType, InvalidInput> {
    let context = Context {
        this: Slot {
            ty: start,
            ..Default::default()
        },
        ..Default::default()
    };
    let tail = match steps {
        [Step::Root | Step::From(_) | Step::Prev(_), rest @ ..] => rest,
        _ => steps,
    };
    let (slot, errors) = context.evaluate(tables, tail);
    match errors.into_iter().next() {
        Some((link, _, found)) => Err(InvalidInput {
            link: link.into(),
            input: found.ty,
        }),
        None => Ok(slot.ty),
    }
}

#[derive(Clone, Default)]
pub(crate) struct Context {
    pub this: Slot,
    pub root: Slot,
    pub from: Vec<Slot>,
    prev: Vec<Slot>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Slot {
    pub ty: ScopeType,
    pub source: Option<RuleSource>,
    pub origin: SlotOrigin,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum SlotOrigin {
    #[default]
    Rule,
    /// Incoming event slot, zero-based, while collecting calls.
    Incoming(usize),
    /// The first link on a symbolic slot must accept an incoming type.
    Linked(usize, String),
    /// Every possible caller must satisfy the command or link.
    Inferred,
}

impl Slot {
    fn named(tables: &ScopeTables, name: &str, source: RuleSource) -> Self {
        let ty = match name {
            "any" | "all" => ScopeType::Any,
            "unknown" => ScopeType::Unknown,
            _ => match name
                .strip_prefix("scope_group[")
                .and_then(|s| s.strip_suffix(']'))
            {
                Some(group) => tables
                    .groups
                    .get(group)
                    .map(|members| ScopeType::Types(members.iter().cloned().collect()))
                    .unwrap_or_default(),
                None => ScopeType::single(name),
            },
        };
        Self {
            ty,
            source: Some(source),
            origin: SlotOrigin::Rule,
        }
    }

    pub fn rejected(&self, tables: &ScopeTables, expected: &[String]) -> Option<Self> {
        let ScopeType::Types(types) = &self.ty else {
            return None;
        };
        if expected.is_empty() {
            return None;
        }
        // A rule group matches on overlap. Each inferred caller must be valid.
        let mut rejected = BTreeSet::new();
        for actual in types {
            if expected
                .iter()
                .any(|required| tables.accepts(required, actual))
            {
                if self.origin != SlotOrigin::Inferred {
                    return None;
                }
            } else {
                rejected.insert(actual.clone());
            }
        }
        (!rejected.is_empty()).then(|| Self {
            ty: ScopeType::Types(rejected),
            ..self.clone()
        })
    }
}

type LinkError<'a> = (&'a str, &'a Link, Slot);

impl Context {
    pub fn push(&mut self, slot: Slot) {
        self.prev.insert(0, std::mem::replace(&mut self.this, slot));
    }

    pub fn apply(
        &mut self,
        tables: &ScopeTables,
        options: &[RuleOption],
        source: RuleSource,
        initial: bool,
    ) {
        for option in options {
            match option {
                RuleOption::PushScope(name) => {
                    let slot = Slot::named(tables, name, source.clone());
                    if initial {
                        self.root = slot.clone();
                        self.this = slot;
                    } else {
                        self.push(slot);
                    }
                }
                RuleOption::ReplaceScopes(pairs) | RuleOption::ReplaceScope(pairs) => {
                    let inherit_root = initial
                        && self.root.source.is_none()
                        && !pairs
                            .iter()
                            .any(|(key, _)| key.eq_ignore_ascii_case("root"));
                    for (key, name) in pairs {
                        let slot = match name.as_str() {
                            "root" => self.root.clone(),
                            "this" => self.this.clone(),
                            _ => Slot::named(tables, name, source.clone()),
                        };
                        match key.to_ascii_lowercase().as_str() {
                            "this" => {
                                if inherit_root {
                                    self.root = slot.clone();
                                }
                                self.this = slot;
                            }
                            "root" => self.root = slot,
                            key if !key.is_empty() && key.trim_start_matches("from").is_empty() => {
                                replace(&mut self.from, key.len() / 4, slot)
                            }
                            key if !key.is_empty() && key.trim_start_matches("prev").is_empty() => {
                                replace(&mut self.prev, key.len() / 4, slot)
                            }
                            _ => (),
                        }
                    }
                }
                _ => (),
            }
        }
    }

    pub fn evaluate<'a>(
        &self,
        tables: &ScopeTables,
        steps: &[Step<'a>],
    ) -> (Slot, Vec<LinkError<'a>>) {
        let mut errors = Vec::new();
        let mut current = self.this.clone();
        for step in steps {
            current = match step {
                Step::This => continue,
                Step::Root => self.root.clone(),
                Step::From(n) => n
                    .checked_sub(1)
                    .and_then(|i| self.from.get(i))
                    .cloned()
                    .unwrap_or_default(),
                Step::Prev(n) => n
                    .checked_sub(1)
                    .and_then(|i| self.prev.get(i))
                    .cloned()
                    .unwrap_or_default(),
                Step::EventTarget => Slot::default(),
                Step::Link(name, link) => {
                    if let Some(found) = current.rejected(tables, &link.input_scopes) {
                        let all_rejected = found.ty == current.ty;
                        errors.push((*name, *link, found));
                        if all_rejected {
                            return (Slot::default(), errors);
                        }
                    }
                    let mut output = link
                        .output_scope
                        .as_deref()
                        .map(|s| Slot::named(tables, s, link.source.clone()))
                        .unwrap_or_default();
                    output.origin = match current.origin {
                        SlotOrigin::Incoming(i) => SlotOrigin::Linked(i, (*name).into()),
                        guard @ SlotOrigin::Linked(..) => guard,
                        _ => SlotOrigin::Rule,
                    };
                    output
                }
            }
        }
        (current, errors)
    }
}

fn replace(chain: &mut Vec<Slot>, depth: usize, slot: Slot) {
    if chain.len() < depth {
        chain.resize_with(depth, Slot::default);
    }
    chain[depth - 1] = slot;
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selectors_and_chains() {
        let tables = &pdx_rules::bundled().scopes;
        for (text, start, expected) in [
            ("capital_scope", "country", "colony"),
            ("root.owner", "planet", "country"),
            ("hidden:ROOT.owner.capital_scope?", "ship", "colony"),
            ("parameter:leader", "pop_faction", "country"),
            ("prevprev", "ship", "ship"),
            ("from.from", "planet", "planet"),
        ] {
            let steps = parse(tables, text).unwrap();
            assert_eq!(
                resolve(tables, &steps, ScopeType::single(start)),
                Ok(ScopeType::single(expected)),
                "{text}"
            );
        }
        for text in ["from.from", "fromfrom"] {
            assert!(matches!(
                parse(tables, text).unwrap().as_slice(),
                [Step::From(2)]
            ));
        }
        assert!(matches!(
            parse(tables, "prevprev").unwrap().as_slice(),
            [Step::Prev(2)]
        ));
        for text in [
            "reptilian_01",
            "root.invalid",
            "owner.",
            "event_target:",
            "root..owner",
            "rootroot",
        ] {
            assert!(parse(tables, text).is_none(), "{text}");
        }
    }

    #[test]
    fn unknown_and_any_are_distinct_from_a_bad_input() {
        let tables = &pdx_rules::bundled().scopes;
        let check = |text: &str, start| resolve(tables, &parse(tables, text).unwrap(), start);
        for text in ["prev", "this", "from"] {
            assert_eq!(check(text, ScopeType::Unknown), Ok(ScopeType::Unknown));
        }
        assert_eq!(
            check("event_target:probe", ScopeType::single("country")),
            Ok(ScopeType::Unknown)
        );
        assert_eq!(
            check("target", ScopeType::single("spy_network")),
            Ok(ScopeType::Any)
        );
        assert_eq!(
            check("capital_scope", ScopeType::single("planet")),
            Err(InvalidInput {
                link: "capital_scope".into(),
                input: ScopeType::single("planet")
            })
        );
    }
}
