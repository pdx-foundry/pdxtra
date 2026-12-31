//! Classify names while the checker still knows which rule matched.
use super::{Checker, KeyMatch, Span, plain, values};
use crate::{Highlight, HighlightKind as H, scope};
use pdx_rules::{Expression, RegistryKind, Rule, ScopeSlot};
use pdxscript::script::syntax::{Entry, SyntaxNode};

fn command(category: &str) -> Option<H> {
    match category {
        "trigger" => Some(H::Trigger),
        "effect" => Some(H::Effect),
        "modifier" => Some(H::Modifier),
        _ => None,
    }
}

impl Checker<'_> {
    pub(super) fn highlight(&mut self, span: Span, kind: H, declaration: bool) {
        let Some((path, out)) = &mut self.highlights else {
            return;
        };
        let source = self.item.author_origin(span.clone()).source;
        if source.path == *path && source.range.len() == span.len() {
            out.push(Highlight {
                range: source.range,
                kind,
                declaration,
            });
        }
    }

    pub(super) fn highlight_header(&mut self, node: &SyntaxNode, kind: &RegistryKind) {
        let Some(entry) = Entry::cast(node.clone()) else {
            return;
        };
        if let Some(marker) = entry.marker().and_then(|m| m.name()) {
            self.highlight(marker.text_range().into(), H::Type, false);
        } else if kind.name_field.is_some()
            && let Some(key) = entry.key()
        {
            // The ID lives inside the body, as in country_event = { id = echo.1 }.
            self.highlight(key.syntax().text_range().into(), H::Type, false);
        }
    }

    pub(super) fn highlight_key(&mut self, key: &SyntaxNode, rule: &Rule) {
        let kind = match &rule.key {
            Some(Expression::Alias { category, .. }) => command(category).unwrap_or(H::Field),
            Some(Expression::Scope(_) | Expression::ScopeGroup(_) | Expression::ScopeField) => {
                return self.highlight_scope(key);
            }
            Some(Expression::Int(_) | Expression::Float(_) | Expression::Bool) => return,
            _ => H::Field,
        };
        self.highlight(key.text_range().into(), kind, false);
    }

    // Values with no navigation site, such as area = physics or
    // export_trigger_value_to_variable = { trigger = num_pops ... }.
    pub(super) fn highlight_value(&mut self, node: &SyntaxNode, expr: &Expression) {
        let kind = match expr {
            Expression::Enum(_)
                if self.computed(expr, &plain::text(node)) == Some(KeyMatch::Known) =>
            {
                H::EnumMember
            }
            Expression::Kind { name, .. } if name == "modifier" => H::Modifier,
            Expression::AliasKeysField(category) => {
                let Some(kind) = command(category) else {
                    return;
                };
                kind
            }
            _ => return,
        };
        if !values::deferred(&plain::text(node)) {
            self.highlight(node.text_range().into(), kind, false);
        }
    }

    pub(super) fn highlight_event_scope(&mut self, node: SyntaxNode) {
        let Some(entry) = Entry::cast(node) else {
            return;
        };
        if let Some(key) = entry.key() {
            self.highlight(key.syntax().text_range().into(), H::ScopeSlot, true);
        }
        if let Some(value) = entry.value()
            && scope::declared_type(&self.rules.scopes, &plain::text(value.syntax())).is_some()
        {
            self.highlight(value.syntax().text_range().into(), H::Type, false);
        }
    }

    // Only parsed selectors reach here. Leave the name in event_target:friend
    // to target resolution, and punctuation to the syntax grammar.
    pub(super) fn highlight_scope(&mut self, node: &SyntaxNode) {
        let raw = node.to_string();
        let start = usize::from(node.text_range().start()) + usize::from(raw.starts_with('"'));
        let text = crate::scalar_contents(&raw);
        self.highlight_links(text, start);
        self.highlight_owner(text, start);
    }

    // A trailing @scope qualifies a flag, variable or saved target. A leading
    // @ belongs to a scripted variable and has no scope of its own.
    pub(super) fn highlight_owner(&mut self, text: &str, start: usize) {
        if let Some((name, owner)) = text.split_once('@')
            && !name.is_empty()
            && scope::parse(&self.rules.scopes, owner).is_some()
        {
            self.highlight_links(owner, start + name.len() + 1);
        }
    }

    fn highlight_links(&mut self, text: &str, start: usize) {
        for (part, range) in scope::segments(text) {
            let name = part.split_once(':').map_or(part, |(prefix, _)| prefix);
            let kind = if ScopeSlot::from_name(&name.to_ascii_lowercase()).is_some() {
                H::ScopeSlot
            } else {
                H::ScopeLink
            };
            let at = start + range.start;
            self.highlight(at..at + name.len(), kind, false);
            if part.contains('@') {
                break;
            }
        }
    }
}
