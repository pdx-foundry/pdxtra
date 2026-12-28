//! An if/else_if/else chain is one alternative in its enclosing OR. Each
//! type test splits the remaining path in two. A different kind of limit
//! can run for either type, so it keeps its ordinary scope requirements.
use super::{Checker, Collector, Constraint, plain};
use crate::scope::{ScriptInput, SlotOrigin};
use pdxscript::script::syntax::{Entry, Value};

#[derive(Default)]
pub(in crate::registry::fields) struct Branches {
    tests: Vec<(ScriptInput, String)>,
    last: Clause,
}

#[derive(Default, PartialEq)]
enum Clause {
    #[default]
    Other,
    If,
    Guarded,
}

impl Branches {
    pub fn enter(&mut self, checker: &mut Checker, union: bool, name: &str, entry: &Entry) {
        let continuation = self.last != Clause::Other
            && (name.eq_ignore_ascii_case("else_if") || name.eq_ignore_ascii_case("else"));
        let conditional = name.eq_ignore_ascii_case("if")
            || (continuation && name.eq_ignore_ascii_case("else_if"));
        let test = if conditional && let SlotOrigin::Open(slot) = checker.scope.this.origin {
            type_test(entry, checker).map(|name| (slot, name))
        } else {
            None
        };
        let Some(script) = &mut checker.script else {
            return;
        };
        if continuation {
            self.fallback(script);
        } else {
            self.finish(script);
            if union {
                script.scope(Constraint::Arm);
            }
        }

        self.last = if let Some(test) = test {
            self.tests.push(test);
            script.scope(Constraint::Arm);
            Clause::Guarded
        } else if conditional {
            Clause::If
        } else {
            Clause::Other
        };
    }

    // The enclosing block restores its scope after this arm. The current
    // test succeeds here, while all earlier tests in the chain failed.
    pub fn narrow(&self, checker: &mut Checker) {
        if self.tests.is_empty() {
            return;
        }
        let tables = &checker.rules.scopes;
        let crate::scope::ScopeType::Types(types) = &mut checker.scope.this.ty else {
            return;
        };
        for (i, (_, name)) in self.tests.iter().enumerate() {
            let positive = self.last == Clause::Guarded && i + 1 == self.tests.len();
            types.retain(|ty| tables.accepts(name, ty) == positive);
        }
    }

    fn fallback(&mut self, script: &mut Collector) {
        if self.last == Clause::Guarded {
            // Without an else, the false path imposes no requirements.
            script.scope(Constraint::Arm);
        }
    }

    pub fn finish(&mut self, script: &mut Collector) {
        self.fallback(script);
        while let Some((slot, name)) = self.tests.pop() {
            script.scope(Constraint::EndIf(slot, name));
        }
        self.last = Clause::Other;
    }
}

// A compound limit can fail even when the type matches. Only a single
// literal test proves which scopes can reach the other branch.
fn type_test(entry: &Entry, checker: &Checker) -> Option<String> {
    if entry.operator()?.syntax().text() != "=" {
        return None;
    }
    let block = entry.value().and_then(plain::block)?;
    let mut limits = block.entries().filter(|field| {
        field
            .key()
            .is_some_and(|key| plain::text(key.syntax()).eq_ignore_ascii_case("limit"))
    });
    let limit = limits.next()?;
    if limits.next().is_some() || limit.operator()?.syntax().text() != "=" {
        return None;
    }
    let condition = limit.value().and_then(plain::block)?;
    let mut children = condition.syntax().children();
    let test = Entry::cast(children.next()?)?;
    if children.next().is_some()
        || !plain::text(test.key()?.syntax()).eq_ignore_ascii_case("is_scope_type")
        || test.operator()?.syntax().text() != "="
    {
        return None;
    }
    let value = test.value()?;
    let forms = checker
        .aliases
        .get("trigger")?
        .literal
        .get("is_scope_type")?;
    if !forms.iter().any(|form| checker.accepts_form(form, &value)) {
        return None;
    }
    let Value::Scalar(value) = value else {
        return None;
    };
    let name = plain::text(value.syntax()).to_ascii_lowercase();
    (!name.is_empty() && !name.contains(['$', '@'])).then_some(name)
}
