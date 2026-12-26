//! Scope syntax and link typing without a script context.
use pdx_rules::{Link, ScopeTables};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeType {
    Types(BTreeSet<String>),
    Any,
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
    let mut current = start;
    for (i, step) in steps.iter().enumerate() {
        match step {
            Step::This => (),
            Step::Root | Step::Prev(_) | Step::From(_) if i == 0 => (),
            Step::Root | Step::Prev(_) | Step::From(_) | Step::EventTarget => {
                current = ScopeType::Unknown
            }
            Step::Link(name, link) => {
                if let ScopeType::Types(types) = &current
                    && !link.input_scopes.is_empty()
                    && !types.iter().any(|actual| {
                        link.input_scopes
                            .iter()
                            .any(|required| tables.accepts(required, actual))
                    })
                {
                    return Err(InvalidInput {
                        link: (*name).into(),
                        input: current,
                    });
                }
                current = match link.output_scope.as_deref() {
                    None => ScopeType::Unknown,
                    Some("any") => ScopeType::Any,
                    Some(scope) => ScopeType::single(scope),
                };
            }
        }
    }
    Ok(current)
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
