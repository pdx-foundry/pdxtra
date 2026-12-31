//! Resolve scope-dependent offers only after incoming events and saved targets are known.
use super::{Cursor, Span, analysis, compatible, enum_members, indexes, scripts};
use crate::{
    Project,
    scope::{self, Context, ScopeSlot, ScopeType},
};
use pdx_rules::{Expression, Rule, RuleOption, Rules};
use salsa::Database;

#[derive(PartialEq, Eq)]
pub(super) enum Request {
    Aliases(String, Context),
    Links(Vec<(Context, ScopeType)>),
    Modifiers(Context),
}

pub(super) struct SelectorEdit<'a> {
    pub range: Span,
    prefix: &'a str,
    suffix: &'a str,
    target_only: bool,
}

impl Cursor {
    pub(super) fn request(&mut self, request: Request) {
        if !self.scoped.contains(&request) {
            self.scoped.push(request);
        }
    }

    pub(in crate::registry::fields) fn needs_scope(&self) -> bool {
        !self.scoped.is_empty()
    }

    pub(in crate::registry::fields) fn take_scopes(&mut self, resolved: Self) {
        self.scoped = resolved.scoped;
    }

    pub(super) fn selector_edit<'a>(
        &self,
        token: &'a str,
        point: usize,
    ) -> Option<SelectorEdit<'a>> {
        if !self.scoped.iter().any(|r| matches!(r, Request::Links(_))) {
            return None;
        }
        let start = token[..point].rfind(['.', '@', '|']).map_or(0, |i| i + 1);
        let end = token[point..]
            .find(['.', '@', '|', '?'])
            .map_or(token.len(), |i| point + i);
        let target = token[start..end]
            .to_ascii_lowercase()
            .starts_with("event_target:");
        (target || start > 0 || end < token.len()).then_some(SelectorEdit {
            range: start..end,
            prefix: &token[..start],
            suffix: &token[end..],
            target_only: target,
        })
    }

    pub(super) fn scoped_candidates(
        &mut self,
        db: &dyn Database,
        project: Project,
        edit: Option<&SelectorEdit<'_>>,
    ) {
        let rules = project.rules(db);
        for request in std::mem::take(&mut self.scoped) {
            match request {
                Request::Links(uses) => self.links(db, project, &uses, edit),
                _ if edit.is_some() => (),
                Request::Modifiers(scope) => self.modifiers(rules, &scope),
                Request::Aliases(category, scope) => self.aliases(db, project, &category, &scope),
            }
        }
    }

    fn aliases(&mut self, db: &dyn Database, project: Project, category: &str, scope: &Context) {
        let rules = project.rules(db);
        for rule in rules
            .aliases
            .get(category)
            .into_iter()
            .flat_map(|names| names.values())
            .flatten()
        {
            let Some(Expression::Alias { key, .. }) = &rule.key else {
                continue;
            };
            let requirements = rule.options.iter().filter_map(|option| match option {
                RuleOption::Scopes(names) if !names.is_empty() => {
                    Some((ScopeSlot::This, names.iter()))
                }
                _ => None,
            });
            let Some(detail) = command_detail(rules, scope, category, requirements) else {
                continue;
            };
            match key.as_ref() {
                Expression::Literal(name) => self.offer(name, &detail),
                // Scope selectors and script signatures have their own checks.
                Expression::Scope(_) | Expression::ScopeGroup(_) | Expression::ScopeField => (),
                Expression::Kind { name, .. } if scripts::is_script(name) => (),
                expr => {
                    let mut choices = Cursor::default();
                    choices.expression(rules, expr, category, scope);
                    choices.candidates(db, project, "");
                    for ((name, _), image) in choices.offers {
                        self.offer_with_image(&name, &detail, image);
                    }
                }
            }
        }

        if category == "modifier" {
            return self.modifiers(rules, scope);
        }
        let Some(kind) = scripts::kind_for(category) else {
            return;
        };
        let scripts = analysis::script_inference(db, project);
        let libraries = scripts::libraries(db, project);
        for index in indexes(db, project) {
            for id in index.get(kind).into_iter().flat_map(|ids| ids.keys()) {
                let call = scripts.callable(kind, id, libraries);
                let requirements = call
                    .iter()
                    .flat_map(|call| &call.signature.scopes)
                    .filter_map(|(&slot, required)| match required {
                        ScopeType::Types(names) => Some((slot, names.iter())),
                        _ => None,
                    });
                if let Some(detail) = command_detail(rules, scope, kind, requirements) {
                    self.offer(id, &detail);
                }
            }
        }
    }

    fn links(
        &mut self,
        db: &dyn Database,
        project: Project,
        uses: &[(Context, ScopeType)],
        edit: Option<&SelectorEdit<'_>>,
    ) {
        let tables = &project.rules(db).scopes;
        // Parse a complete path so repeated FROM and PREV selectors combine
        // across the edit and saved targets on either side keep their types.
        let targets = &self.reachable;
        let accepts = |name: &str| {
            let path;
            let text = if let Some(edit) = edit {
                path = format!("{}{}{}", edit.prefix, name, edit.suffix);
                &path
            } else {
                name
            };
            let Some(steps) = scope::parse(tables, text) else {
                return false;
            };
            uses.iter().all(|(context, expected)| {
                let mut possible = true;
                let (result, _) = context.evaluate_links(
                    tables,
                    &steps,
                    |id| targets.get(id).cloned().unwrap_or_default(),
                    |input, link| {
                        if input
                            .rejected(tables, &link.input_scopes)
                            .is_some_and(|bad| bad.ty == input.ty)
                        {
                            possible = false;
                        }
                    },
                );
                possible && compatible(project.rules(db), &result.ty, expected)
            })
        };
        let mut offer = |name: &str, detail: &str| {
            if accepts(name) {
                self.offers.insert((name.into(), detail.into()), None);
            }
        };
        for name in targets.keys() {
            offer(&format!("event_target:{name}"), "event_target");
        }
        if edit.is_some_and(|e| e.target_only) {
            return;
        }

        for (name, link) in &tables.links {
            let Some(output) = &link.output_scope else {
                continue;
            };
            let mut detail = String::from("scope");
            if !link.input_scopes.is_empty() {
                detail.push_str(&format!(" from {}", link.input_scopes.join(" | ")));
            }
            detail.push_str(&format!(" → {}", tables.display_name(output)));
            match (&link.prefix, &link.data_source) {
                (None, None) => offer(name, &detail),
                (Some(prefix), Some(data)) => {
                    if let Some(key) = data
                        .strip_prefix("enum[")
                        .and_then(|key| key.strip_suffix(']'))
                    {
                        for member in enum_members(db, project, key) {
                            offer(&format!("{prefix}{member}"), &detail);
                        }
                    }
                }
                _ => (),
            }
        }
        for name in ["this", "root", "from", "prev"] {
            offer(name, "scope");
        }
        for chain in [ScopeSlot::From, ScopeSlot::Prev] {
            for depth in 2.. {
                let slot = chain(depth);
                if !uses.iter().any(|(scope, _)| scope.slot_ref(slot).is_some()) {
                    break;
                }
                offer(&slot_name(slot), "scope");
            }
        }
    }

    fn modifiers(&mut self, rules: &Rules, scope: &Context) {
        let categories = rules
            .tables
            .get("modifier_categories")
            .into_iter()
            .flatten()
            .filter_map(|category| {
                let scopes = category
                    .children()
                    .iter()
                    .find(|r| r.literal_key() == Some("supported_scopes"))?;
                let required = ScopeType::Types(words(scopes).map(str::to_owned).collect());
                Some((
                    category.literal_key()?,
                    compatible(rules, &scope.this.ty, &required),
                ))
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        for entry in rules.tables.get("modifiers").into_iter().flatten() {
            let Some(name) = entry.literal_key() else {
                continue;
            };
            let applicable = words(entry)
                .filter(|key| categories.get(key) != Some(&false))
                .collect::<Vec<_>>();
            if !applicable.is_empty() {
                self.offer(name, &format!("modifier ({})", applicable.join(", ")));
            }
        }
    }
}

fn words(rule: &Rule) -> impl Iterator<Item = &str> {
    rule.literal_value()
        .into_iter()
        .chain(rule.children().iter().filter_map(Rule::literal_value))
}

// Checking requires every inferred caller to work. Completion only needs
// one possible match, and keeps the other requirements visible to the author.
fn command_detail<'a>(
    rules: &Rules,
    scope: &Context,
    kind: &str,
    requirements: impl Iterator<Item = (ScopeSlot, impl Iterator<Item = &'a String> + Clone)>,
) -> Option<String> {
    let mut detail = kind.to_owned();
    for (slot, names) in requirements {
        if names
            .clone()
            .any(|name| matches!(name.as_str(), "any" | "all"))
        {
            continue;
        }
        if let Some(actual) = scope.slot_ref(slot)
            && let ScopeType::Types(found) = &actual.ty
            && !found
                .iter()
                .any(|a| names.clone().any(|r| rules.scopes.accepts(r, a)))
        {
            return None;
        }
        let slot = slot_name(slot);
        let types = names
            .map(|s| rules.scopes.display_name(s))
            .collect::<Vec<_>>();
        detail.push_str(&format!(" ({slot} = {})", types.join(" | ")));
    }
    Some(detail)
}

pub(super) fn slot_name(slot: ScopeSlot) -> String {
    match slot {
        ScopeSlot::This => "this".into(),
        ScopeSlot::Root => "root".into(),
        ScopeSlot::From(n) => "from".repeat(n),
        ScopeSlot::Prev(n) => "prev".repeat(n),
    }
}
