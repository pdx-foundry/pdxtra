use super::{Checker, names::Occurrence, values::deferred};
use crate::{SavedTarget, Severity, scope::ScopeType};
use pdxscript::script::syntax::{Kind, SyntaxNode};
use std::collections::BTreeMap;

pub(super) type Types = BTreeMap<String, ScopeType>;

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
    // A scope can also occur in a scalar, a list or an unchecked script argument.
    // Walk the expanded item once, independent of alternative rule matches.
    pub(super) fn collect_targets(&mut self) {
        for node in self.item.syntax().descendants() {
            if !matches!(node.kind(), Kind::Key | Kind::Scalar)
                || node.parent().is_some_and(|p| p.kind() == Kind::Key)
            {
                continue;
            }
            let raw = node.to_string();
            let text = raw.trim_matches('"');
            if node.kind() == Kind::Key
                && let Some(global) = save_global(text)
            {
                self.collect_save(&node, global);
            } else if text.contains(':') {
                if node.kind() == Kind::Scalar
                    && node.prev_sibling().is_some_and(|key| {
                        key.kind() == Kind::Key
                            && super::plain::text(&key).eq_ignore_ascii_case("log")
                    })
                {
                    continue;
                }
                let start =
                    usize::from(node.text_range().start()) + usize::from(raw.starts_with('"'));
                self.collect_reads(text, start);
            }
        }
    }

    fn collect_save(&mut self, key: &SyntaxNode, global: bool) {
        let Some(value) = key.next_sibling().filter(|v| v.kind() == Kind::Scalar) else {
            return;
        };
        let raw = value.to_string();
        let name = raw.trim_matches('"').split('@').next().unwrap();
        if name.is_empty() || deferred(name) {
            return;
        }
        let offset = usize::from(key.text_range().start());
        let scope = self.save_scopes.remove(&offset).unwrap_or_default();
        self.saves
            .entry(name.into())
            .or_default()
            .push(SavedTarget { global, scope });
        let start = usize::from(value.text_range().start()) + usize::from(raw.starts_with('"'));
        self.target_name(name, start, true);
    }

    fn collect_reads(&mut self, text: &str, mut pos: usize) {
        for part in text.split(['.', '@', '|']) {
            let step = part.trim_end_matches('?');
            let mut prefix = step;
            while let Some((_, tail)) = prefix.split_once(':') {
                if let Some(name) = crate::scope::target_name(prefix) {
                    if !name.contains([':', ' ', '$']) {
                        self.target_name(name, pos + step.len() - name.len(), false);
                    }
                    break;
                }
                prefix = tail;
            }
            pos += part.len() + 1;
        }
    }

    fn target_name(&mut self, name: &str, start: usize, write: bool) {
        self.names.push(Occurrence {
            set: "event_target".into(),
            alternatives: vec![],
            name: name.into(),
            write,
            severity: Severity::Error,
            origin: self.item.origin_at(start..start + name.len()),
        });
    }
}
