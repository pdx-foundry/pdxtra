use super::{ConfigDiagnostic, Manifest};
use pdx_analysis::scope::{self, ScopeSlot};
use pdx_rules::{RuleSource, Rules, ScopeOverride};
use std::{ops::Range, sync::Arc};
use toml_edit::{Document, Item};

impl Manifest {
    fn override_error(&self, span: Option<Range<usize>>, message: String) -> ConfigDiagnostic {
        let range = span.unwrap_or_default();
        ConfigDiagnostic {
            code: "invalid-rule-override",
            warning: false,
            missing_rule_revision: None,
            path: self.path.clone(),
            line: 1 + self.source[..range.start].matches('\n').count(),
            range,
            message,
        }
    }

    pub(super) fn apply_overrides(
        &self,
        doc: &Document<&str>,
        rules: &mut Arc<Rules>,
    ) -> Result<Vec<ConfigDiagnostic>, Vec<ConfigDiagnostic>> {
        let Some(item) = doc.get("rules").and_then(|table| table.get("overrides")) else {
            return Ok(vec![]);
        };
        let Some(table) = item.as_table_like() else {
            return Err(vec![self.override_error(
                item.span(),
                "Expected a [rules.overrides] table.".into(),
            )]);
        };

        // Resolve parent scopes before checking whether a child repeats an inherited type.
        let mut entries: Vec<_> = table.iter().collect();
        entries.sort_by_key(|(path, _)| path.matches('.').count());
        let mut diagnostics = Vec::new();
        for (path, item) in entries {
            let slots = match self.slots(item, rules) {
                Ok(slots) => slots,
                Err(error) => {
                    diagnostics.push(error);
                    continue;
                }
            };
            let range = table
                .key(path)
                .and_then(|key| key.span())
                .or_else(|| item.span())
                .unwrap_or_default();
            let line = 1 + self.source[..range.start].matches('\n').count();
            let source = RuleSource {
                file: self.path.to_string_lossy().into(),
                line,
            };
            let correction = ScopeOverride { slots, source };
            let (code, warning, message) = match scope::override_rule(
                Arc::make_mut(rules),
                path,
                correction,
            ) {
                None => (
                    "unknown-rule-path",
                    false,
                    format!("No rule matches '{path}'."),
                ),
                Some(false) => (
                    "redundant-rule-override",
                    true,
                    format!(
                        "Rule '{path}' already supplies these scope types. Remove this override."
                    ),
                ),
                Some(true) => continue,
            };
            diagnostics.push(ConfigDiagnostic {
                code,
                warning,
                message,
                line,
                range,
                path: self.path.clone(),
                missing_rule_revision: None,
            });
        }

        if diagnostics.iter().any(|d| !d.warning) {
            return Err(diagnostics);
        }
        Ok(diagnostics)
    }

    fn slots(
        &self,
        item: &Item,
        rules: &Rules,
    ) -> Result<Vec<(ScopeSlot, String)>, ConfigDiagnostic> {
        let Some(table) = item.as_table_like().filter(|t| !t.is_empty()) else {
            return Err(self.override_error(
                item.span(),
                "Expected one or more scope slots, such as { from = \"country\" }.".into(),
            ));
        };
        let mut slots = Vec::new();
        for (name, value) in table.iter() {
            let Some(slot) = ScopeSlot::from_name(name) else {
                let span = table.key(name).and_then(|key| key.span());
                let message = format!(
                    "Unknown scope slot '{name}'. Use this, root, from, prev or a repeated from or prev."
                );
                return Err(self.override_error(span, message));
            };
            let Some(ty) = value
                .as_str()
                .and_then(|ty| scope::declared_type(&rules.scopes, ty))
            else {
                return Err(self.override_error(
                    value.span(),
                    format!("Expected a known scope type for '{name}'."),
                ));
            };
            slots.push((slot, ty));
        }
        Ok(slots)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdx_analysis::{Database, File, Project, diagnostics};

    const RULES: &str = include_str!("../../tests/fixtures/overrides/army.cwt");
    const VALID: &str = include_str!("../../tests/fixtures/overrides/valid.toml");

    fn apply(source: &str) -> (Arc<Rules>, Vec<ConfigDiagnostic>) {
        let mut rules = Arc::new(Rules::load(&[("army.cwt", RULES)]).unwrap());
        let manifest = Manifest {
            path: "pdx.toml".into(),
            source: source.into(),
        };
        let doc = Document::parse(source).unwrap();
        let diagnostics = manifest
            .apply_overrides(&doc, &mut rules)
            .unwrap_or_else(|errors| errors);
        (rules, diagnostics)
    }

    #[test]
    fn override_diagnostic_pairs() {
        let cases = [
            (
                "unknown-rule-path",
                include_str!("../../tests/fixtures/overrides/unknown-rule-path.toml"),
                "\"army.missing\"",
            ),
            (
                "invalid-rule-override",
                include_str!("../../tests/fixtures/overrides/invalid-rule-override.toml"),
                "form",
            ),
            (
                "redundant-rule-override",
                include_str!("../../tests/fixtures/overrides/redundant-rule-override.toml"),
                "\"army.resources\"",
            ),
        ];
        for (code, text, marked) in cases {
            let (_, diagnostics) = apply(text);
            assert_eq!(diagnostics.len(), 1);
            let diagnostic = &diagnostics[0];
            assert_eq!(diagnostic.code, code);
            assert_eq!(diagnostic.warning, code == "redundant-rule-override");
            assert_eq!(diagnostic.line, 2);
            assert_eq!(&text[diagnostic.range.clone()], marked);
        }
        assert!(apply(VALID).1.is_empty());
    }

    #[test]
    fn root_and_repeated_slots_are_independent() {
        let (rules, messages) = apply(
            r#"
[rules.overrides]
"army.resources" = { fromfrom = "country", prevprev = "planet" }
army = { this = "country" }
"#,
        );
        assert!(messages.is_empty());
        let db = Database::default();
        let source = r#"a: army = { resources = {
            country_only = yes
            root = { planet_only = yes }
            from = { country_only = yes }
            fromfrom = { planet_only = yes }
            prevprev = { country_only = yes }
        } }"#;
        let file = File::new(&db, "src/mod.pdx".into(), source.into());
        let project = Project::new(&db, "src/mod.pdx".into(), vec![file], rules);
        let errors = diagnostics(&db, project);
        assert_eq!(errors.len(), 3, "{errors:?}");
        for (error, expected) in errors.iter().zip(["species", "country", "planet"]) {
            assert_eq!(
                error.arguments.last(),
                Some(&pdx_analysis::Argument::ScopeType(expected.into()))
            );
        }
        assert_eq!(errors[1].scope_source.as_ref().unwrap().line, 3);
    }
}
