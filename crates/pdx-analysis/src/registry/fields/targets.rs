//! Target reads, saved scopes and control flow share the selected rule traversal.
use super::{Checker, names::Occurrence, plain, resolve, values::deferred};
use crate::{Origin, ParameterType, SavedTarget, Severity, scope::ScopeType};
use pdx_rules::{Expression, Rule, RuleValue};
use pdxscript::script::syntax::{Entry, Kind, SyntaxNode};

mod flow;
mod graph;
mod overwrite;
mod report;
mod solve;
mod state;
mod window;

pub use flow::TargetFlowFacts;
pub(super) use flow::{Body, Collector, FileFlow, Fire, Key, Mark, Operand, Origins};
pub(super) use report::{Report as Types, Solution};
pub(super) use solve::solve;
pub(super) use state::Read;

/// Counts expanded read sites, independently of execution frequency.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EventTargetCoverage {
    /// Every possible type is known.
    pub known: usize,
    /// A caller, save, or saved type could not be established.
    pub uncertain: usize,
    /// No path supplies this name and all inputs are known.
    pub missing: usize,
}

pub(super) fn lookup<'a>(
    targets: Option<&'a Types>,
    item: &crate::Item,
    span: super::Span,
    steps: &[crate::scope::Step<'_>],
) -> impl Fn(&str) -> ScopeType + 'a {
    let site = targets
        .filter(|_| {
            steps
                .iter()
                .any(|step| matches!(step, crate::scope::Step::EventTarget(_)))
        })
        .map(|t| (t, item.origin_at(span)));
    move |name| {
        site.as_ref()
            .map(|(t, site)| t.scope(site, name))
            .unwrap_or_default()
    }
}

pub(super) fn save_global(key: &str) -> Option<bool> {
    if key.eq_ignore_ascii_case("save_event_target_as") {
        Some(false)
    } else if key.eq_ignore_ascii_case("save_global_event_target_as") {
        Some(true)
    } else {
        None
    }
}

impl Checker<'_> {
    pub(super) fn target_id(&self, node: &SyntaxNode) -> String {
        match self.scalar(node) {
            crate::registry::variables::Resolved::Literal(id) => id,
            _ => plain::text(node),
        }
    }

    // A direct callback field can supply a caller outside an effect block.
    // Keep that entrance even when this ID also has an ordinary fire edge.
    pub(super) fn target_entry(&mut self, node: &SyntaxNode, rule: &Rule) {
        if self.targets.is_some() {
            return;
        }
        let RuleValue::Scalar(Expression::Kind { name, .. }) = &resolve(self.rules, rule).value
        else {
            return;
        };
        if name == "solar_system_initializer" && rule.literal_key() == Some("initializer") {
            self.flow.fire(
                node,
                Fire::new(Key::Initializer(self.target_id(node)), &[]),
                None,
            );
        }
        if matches!(
            name.as_str(),
            "event" | "on_action" | "scripted_effect" | "scripted_trigger"
        ) {
            if rule.literal_key() == Some("base") {
                // Inheritance can supply an unmodeled body to the derived event.
                if let Some(id) = self.caller {
                    self.flow.external(node, Key::Event(id.into()));
                }
            } else {
                let id = self.target_id(node);
                let id = if name == "event" {
                    self.event_id(id)
                } else {
                    id
                };
                if id != "0" {
                    self.flow.external(node, Key::new(name, &id));
                }
            }
        }
    }

    // Dynamic branches can discard speculative field checks. Keep their
    // concrete target reads, except where a rule identified literal data.
    pub(super) fn collect_targets(&mut self) {
        let mut walk = self.item.syntax().preorder();
        while let Some(event) = walk.next() {
            let rowan::WalkEvent::Enter(node) = event else {
                continue;
            };
            if !matches!(node.kind(), Kind::Key | Kind::Scalar | Kind::Block) {
                continue;
            }
            if self
                .literal_values
                .contains(&usize::from(node.text_range().start()))
            {
                walk.skip_subtree();
                continue;
            }
            if node.kind() == Kind::Block || node.parent().is_some_and(|p| p.kind() == Kind::Key) {
                continue;
            }
            if self.cursor.as_ref().is_some_and(|cursor| cursor.at(&node)) {
                self.flow.cursor(node.text_range().start().into());
            }
            if node.kind() == Kind::Key
                && let Some(global) = save_global(&plain::text(&node))
            {
                self.collect_save(&node, global);
            } else if node.text().contains_char(':') {
                self.read_node(&node);
            }
        }
    }

    pub(super) fn target_value(&mut self, node: &SyntaxNode, forms: &[&Rule]) {
        let parameter =
            self.targets.is_none() && self.script.is_some() && node.text().contains_char('$');
        if !node.text().contains_char(':') && !parameter {
            return;
        }
        let reads_scope = forms
            .iter()
            .any(|rule| match &resolve(self.rules, rule).value {
                RuleValue::Scalar(
                    Expression::Scope(_)
                    | Expression::ScopeGroup(_)
                    | Expression::ScopeField
                    | Expression::ValueField(_)
                    | Expression::IntValueField(_),
                ) => true,
                RuleValue::Scalar(Expression::Value(_) | Expression::ValueSet(_)) => {
                    node.text().contains_char('@')
                }
                _ => false,
            });
        if !reads_scope {
            self.literal_values.insert(node.text_range().start().into());
        } else if parameter && !node.text().contains_char(':') {
            let selector = plain::text(node);
            if let Some((_, owner)) = selector.split_once('@')
                && owner.contains('$')
            {
                self.flow.owner(node.text_range().start().into(), owner);
            } else if selector.starts_with('$') && selector.ends_with('$') {
                self.flow
                    .select(node.text_range().start().into(), &selector, &self.scope);
            }
        }
    }

    pub(super) fn target_arguments(&mut self, kind: &str, id: &str, entry: &Entry) {
        super::scripts::scalar_arguments(entry, ':', |name, value| {
            // A token may be a selector even if no command under it
            // restricts the type. Its use can be after an intervening save.
            let Some(targets) = self.targets else { return };
            let Some(key) = entry.key() else { return };
            let call = self.item.origin_at(key.syntax().text_range().into());
            let at = value.text_range().start().into();
            if let Some(steps) = crate::scope::parse(&self.rules.scopes, &plain::text(value)) {
                for step in steps {
                    if let crate::scope::Step::EventTarget(id) = step
                        && let Some(read) = targets.argument(&call, &name, &id)
                    {
                        self.target_calls.entry(at).or_default().insert(id, read);
                    }
                }
            }
            if !self.target_calls.contains_key(&at) && !self.scope_argument(kind, id, &name, value)
            {
                self.literal_values.insert(at);
            }
        });
    }

    fn scope_argument(&self, kind: &str, id: &str, name: &str, value: &SyntaxNode) -> bool {
        let signature = self
            .signatures
            .and_then(|s| s.get(kind)?.get(id))
            .or_else(|| self.libraries.get(kind, id).map(|entry| &entry.signature));
        signature
            .and_then(|s| s.parameters.get(name))
            .is_some_and(|p| reads_scope(&p.ty, value))
    }

    fn read_node(&mut self, node: &SyntaxNode) {
        let raw = node.to_string();
        let start = usize::from(node.text_range().start()) + usize::from(raw.starts_with('"'));
        let span: super::Span = node.text_range().into();
        let at = span.start;
        let site = self.item.origin_at(span);
        self.collect_reads(raw.trim_matches('"'), start, at, site);
    }

    fn collect_save(&mut self, key: &SyntaxNode, global: bool) {
        let Some(value) = key.next_sibling().filter(|v| v.kind() == Kind::Scalar) else {
            return;
        };
        if self.cursor.as_ref().is_some_and(|cursor| cursor.at(&value)) {
            return;
        }
        let raw = value.to_string();
        let token = raw.trim_matches('"');
        let resolved;
        // A leading @ is a variable. A trailing @scope qualifies a name.
        // Keep the spelling's range even when the resolved id is longer.
        let (name, width) = if token.starts_with('@') {
            resolved = self.target_id(&value);
            let name = if resolved.starts_with('@') {
                resolved.as_str()
            } else {
                resolved.split('@').next().unwrap()
            };
            (name, token.len())
        } else {
            let name = token.split('@').next().unwrap();
            (name, name.len())
        };
        if name.is_empty() {
            return;
        }
        let offset = usize::from(key.text_range().start());
        let slot = self.save_scopes.remove(&offset).unwrap_or_default();
        let start = usize::from(value.text_range().start()) + usize::from(raw.starts_with('"'));
        if self.targets.is_none() {
            self.flow.save(
                offset,
                self.item.origin_at(start..start + width),
                self.item.author_origin(start..start + width),
                name,
                global,
                &slot,
            );
        }
        if deferred(name) {
            return;
        }
        let scope = slot.ty;
        self.saves
            .entry(name.into())
            .or_default()
            .push(SavedTarget { global, scope });
        self.target_name(name, start..start + width, true, None);
    }

    fn collect_reads(&mut self, text: &str, mut pos: usize, at: usize, site: Origin) {
        // A fallback within $PARAM|default$ belongs to the name, unlike
        // the separator between two arguments of a value link.
        let mut parameter = false;
        for part in text.split(|c| {
            if c == '$' {
                parameter = !parameter;
            }
            !parameter && matches!(c, '.' | '@' | '|')
        }) {
            let step = part.trim_end_matches('?');
            let mut prefix = step;
            while let Some((_, tail)) = prefix.split_once(':') {
                if let Some(name) = crate::scope::target_name(prefix) {
                    if !name.contains([':', ' ']) {
                        let end = pos + step.len();
                        let span = end - name.len()..end;
                        if self.targets.is_none() {
                            self.flow.read(
                                at,
                                site.clone(),
                                self.item.author_origin(span.clone()),
                                name,
                            );
                        }
                        if !name.contains('$') || self.targets.is_some_and(|t| t.unresolved(&site))
                        {
                            let read = self
                                .target_calls
                                .get(&at)
                                .and_then(|names| names.get(name))
                                .cloned()
                                .or_else(|| self.targets.map(|t| t.read(&site, name)));
                            self.target_name(name, span, false, read);
                        }
                    }
                    break;
                }
                prefix = tail;
            }
            pos += part.len() + 1;
        }
    }

    fn target_name(&mut self, name: &str, span: super::Span, write: bool, target: Option<Read>) {
        if write || matches!(target, Some(Read::Known { .. })) {
            self.highlight(span.clone(), crate::HighlightKind::EventTarget, write);
        }
        self.names.push(Occurrence {
            target,
            set: "event_target".into(),
            alternatives: vec![],
            name: name.into(),
            write,
            scoped_flag: None,
            missing_severity: Some(Severity::Error),
            origin: self.item.origin_at(span),
        });
    }
}

// Numeric parameters can read scoped variables. An unconstrained scope
// selector is inferred as a token and may carry an explicit @scope suffix.
fn reads_scope(ty: &ParameterType, value: &SyntaxNode) -> bool {
    match ty {
        ParameterType::Scope(_) => true,
        ParameterType::OneOf(options) => options.iter().any(|ty| reads_scope(ty, value)),
        ParameterType::Int | ParameterType::Float => value.text().contains_char('.'),
        ParameterType::Token | ParameterType::Name(_) => value.text().contains_char('@'),
        _ => false,
    }
}
