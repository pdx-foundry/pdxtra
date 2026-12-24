//! Typed Stellaris rules and registry metadata from DragonKnightOfBreeze/cwtools-stellaris-config.

mod expression;
mod options;
mod reader;
pub use expression::{Condition, Expression, Range};
pub use options::{Bounds, RuleOption};
pub use reader::{Operator, Rule, RuleValue};

mod lint;
pub use lint::lint;
mod model;
mod resolve;
pub use model::{Diagnostics, KeyFilter, RegistryKind, Rules, Subtype};

#[cfg(feature = "bundled")]
pub const REVISION: &str = env!("RULE_REVISION");
#[cfg(feature = "bundled")]
const FILES: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/files.rs"));

#[cfg(feature = "bundled")]
/// Loads the embedded revision once per process.
pub fn bundled() -> &'static Rules {
    // PDX-68: switch to strict loading once the upstream corrections are pinned.
    static RULES: std::sync::LazyLock<Rules> = std::sync::LazyLock::new(|| Rules::inspect(FILES));
    &RULES
}

impl Rule {
    pub fn literal_key(&self) -> Option<&str> {
        match &self.key {
            Some(Expression::Literal(text)) => Some(text),
            _ => None,
        }
    }

    /// Returns nested rules in source order, including bare values.
    pub fn children(&self) -> &[Rule] {
        match &self.value {
            RuleValue::Block(nodes) => nodes,
            RuleValue::Scalar(_) => &[],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::registry_kind;

    #[test]
    #[cfg(feature = "bundled")]
    fn loads_every_bundled_declaration() {
        let count = FILES
            .iter()
            .flat_map(|(_, source)| source.lines())
            .filter(|line| line.trim_start().starts_with("type["))
            .count();
        assert_eq!(count, 265);
        assert_eq!(bundled().kinds.len(), count);
        let rules = bundled();
        let lines = FILES
            .iter()
            .flat_map(|(_, s)| s.lines())
            .map(str::trim_start);
        let declarations = |prefix: &str| {
            lines
                .clone()
                .filter(|l| l.starts_with(prefix) && l.contains("] ="))
                .count()
        };
        assert_eq!(declarations("complex_enum["), 28);
        assert_eq!(declarations("single_alias["), 27);
        assert_eq!(rules.complex_enums.len(), 28);
        assert_eq!(rules.single_aliases.len(), 27);
        // 59 of the 221 enum keys are matchers outside an enums section.
        assert_eq!(declarations("enum["), 221);
        assert_eq!(rules.enums.len(), 162);
        assert_eq!(rules.macros["inline_script"].len(), 2);
        assert!(rules.rows.contains_key("component_template"));
        assert!(rules.unions.contains_key("component_template_base"));
        for table in [
            "scopes",
            "scope_groups",
            "links",
            "modifiers",
            "modifier_categories",
            "on_actions",
            "game_rules",
            "overrides",
            "localisation_links",
            "localisation_commands",
            "localisation_promotions",
            "database_object_types",
        ] {
            assert!(!rules.tables[table].is_empty());
        }
        let missing = rules
            .kinds
            .keys()
            .filter(|n| !rules.bodies.contains_key(*n))
            .map(String::as_str)
            .collect::<Vec<_>>();
        assert_eq!(
            missing,
            [
                "dlc_descriptor",
                "resource_region",
                "swapped_ascension_perk",
                "swapped_authority",
                "swapped_civic_or_origin",
                "swapped_ideology_tenet",
                "swapped_job",
                "swapped_menace_perk",
                "swapped_pop_faction",
                "swapped_technology",
                "swapped_tradition"
            ]
        );
    }

    #[test]
    #[cfg(feature = "bundled")]
    fn checks_can_look_up_rules() {
        let rules = bundled();
        let tech = &rules.kinds["technology"];
        assert!(tech.path_strict);
        assert_eq!(tech.localisation.len(), 1);
        assert_eq!(tech.images.len(), 1);
        let fields = rules.bodies["technology"][0].children();
        for name in ["area", "tier", "category"] {
            let field = fields
                .iter()
                .find(|f| f.literal_key() == Some(name))
                .unwrap();
            assert_eq!(field.cardinality, Bounds::default());
            assert_eq!((field.cardinality.min, field.cardinality.max), (1, Some(1)));
        }
        assert_eq!(fields[3].cardinality.min, 0);
        let subtypes = &rules.kinds["event"].subtypes;
        for name in ["triggered", "hidden", "country", "planet"] {
            assert!(subtypes.contains_key(name));
        }
        let country = &subtypes["country"];
        assert_eq!(country.group.as_deref(), Some("event_type"));
        assert_eq!(country.push_scope.as_deref(), Some("country"));
        assert_eq!(country.key_filter.as_ref().unwrap().keys, ["country_event"]);
        assert_eq!(
            subtypes["triggered"].selector.children()[0].literal_key(),
            Some("is_triggered_only")
        );
        assert!(matches!(
            rules.aliases["trigger"]["is_nomadic"][0].value,
            RuleValue::Scalar(Expression::Bool)
        ));
        assert_eq!(
            rules.enums["research_area"],
            ["physics", "society", "engineering"]
        );
        let names = &rules.aliases["name"]["name"];
        assert_eq!(names.iter().map(|n| n.line).collect::<Vec<_>>(), [1, 2, 3]);
        assert!(rules.aliases["modifier_rule"].contains_key("enum[complex_maths_enum]"));
    }

    #[test]
    fn resolves_forward_references_and_rejects_only_bad_rules() {
        let rules = Rules::inspect(&[
            (
                "rules/body.cwt",
                r#"item = {
            good = enum[known]
            bad = enum[missing]
            subtype[!a&b] = { x = <item.a> }
            subtype[!a&missing] = {}
            bad = <item.c>
            bad = <missing>
            bad = scope[missing]
            bad = scope_group[missing]
            bad = single_alias_right[missing]
            alias_name[missing] = bool
            prefix_enum[missing] = int
            ## bad_option = x
            ignored = int
            other = int[bad]
        }
        unknown = {}"#,
            ),
            (
                "rules/types.cwt",
                "types = { type[item] = { subtype[a] = {} subtype[b] = {} } } enums = { enum[known] = { int bool } }",
            ),
        ]);
        assert_eq!(rules.enums["known"], ["int", "bool"]);
        assert_eq!(rules.bodies["item"][0].children().len(), 2);
        assert!(!rules.bodies.contains_key("unknown"));
        let (file, d) = &rules.diagnostics[0];
        assert_eq!(file, "rules/body.cwt");
        assert_eq!(d.kind, "unresolved-reference");
        assert_eq!(d.message, "enum[missing]");
        assert_eq!(
            rules
                .diagnostics
                .iter()
                .map(|(_, d)| d.span.line)
                .collect::<Vec<_>>(),
            [3, 5, 6, 7, 8, 9, 10, 11, 12, 13, 15, 17]
        );
    }

    #[test]
    fn rejected_aliases_cannot_satisfy_other_references() {
        let rules = Rules::inspect(&[(
            "test.cwt",
            "alias[test:key] = single_alias_right[a]\nsingle_alias[a] = enum[missing]\nalias[other:key] = alias_name[test]",
        )]);
        assert!(rules.aliases.is_empty());
        assert!(rules.single_aliases.is_empty());
        assert_eq!(rules.diagnostics.len(), 3);
    }

    #[test]
    fn rejects_revision_with_one_unknown_form() {
        let errors = Rules::load(&[
            ("rules/types.cwt", "types = { type[item] = {} }"),
            (
                "rules/body.cwt",
                "item = {\n good = int\n bad = sceop[fleet]\n}",
            ),
        ])
        .unwrap_err();
        assert_eq!(errors.len(), 1);
        let (file, diagnostic) = &errors[0];
        assert_eq!(file, "rules/body.cwt");
        assert_eq!(diagnostic.span.line, 3);
        assert_eq!(diagnostic.message, "sceop[fleet]");
    }

    #[test]
    fn resolves_targets_inside_value_pairs() {
        let source = "alias[test:key] = value[gui]:<sprite>";
        let errors = Rules::load(&[("test.cwt", source)]).unwrap_err();
        assert_eq!(errors[0].1.message, "<sprite>");
        Rules::load(&[
            ("test.cwt", source),
            ("types.cwt", "types = { type[sprite] = {} }"),
        ])
        .unwrap();
    }

    #[test]
    #[cfg(feature = "bundled")]
    fn diagnostics_match_pinned_rules() {
        let mut actual = String::new();

        for (file, d) in &bundled().diagnostics {
            use std::fmt::Write;
            writeln!(actual, "{}:{} {} {}", file, d.span.line, d.kind, d.message).unwrap();
        }

        assert_eq!(
            actual,
            include_str!("diagnostics.txt").replace("\r\n", "\n")
        );
    }

    #[test]
    #[cfg(feature = "bundled")]
    fn counts_nested_rules_and_options() {
        let lines = FILES
            .iter()
            .flat_map(|(_, s)| s.lines())
            .map(str::trim_start);
        let aliases = lines.clone().filter(|l| l.starts_with("alias["));
        // Two aliases have nested enum keys with a second pair of brackets.

        assert_eq!(
            aliases
                .clone()
                .filter(|l| l.split_once(']').unwrap().1.trim_start().starts_with('='))
                .count(),
            2633
        );
        let expected = (
            aliases.count(),
            lines.clone().filter(|l| l.starts_with("type[")).count(),
            lines
                .filter(|l| {
                    l.strip_prefix("##")
                        .is_some_and(|s| s.trim_start().starts_with("cardinality "))
                })
                .count(),
        );
        assert_eq!(expected, (2635, 265, 7205));
        let (mut aliases, mut types, mut cardinalities) = (0, 0, 0);
        let (nodes, _) = model::read(FILES);
        let rejected = nodes
            .iter()
            .filter(|n| {
                matches!(n.key, Some(Expression::Alias { .. }))
                    && (!n.valid
                        || bundled()
                            .diagnostics
                            .iter()
                            .any(|(file, d)| file == n.file && d.span.line == n.line))
            })
            .count();
        assert_eq!(rejected, 14);
        let retained = bundled()
            .aliases
            .values()
            .flat_map(|category| category.values())
            .map(Vec::len)
            .sum::<usize>();
        assert_eq!(retained + rejected, expected.0);
        let mut enum_keys = 0;
        let mut pending: Vec<_> = nodes.iter().collect();
        while let Some(node) = pending.pop() {
            match node.key {
                Some(Expression::Alias { .. }) => aliases += 1,
                Some(Expression::Type(_)) => types += 1,
                Some(Expression::Enum(_)) => enum_keys += 1,
                _ => {}
            }
            cardinalities += node
                .options
                .iter()
                .filter(|o| matches!(o, RuleOption::Cardinality(_)))
                .count();
            if let RuleValue::Block(children) = &node.value {
                pending.extend(children);
            }
        }
        assert_eq!((aliases, types, cardinalities), expected);
        assert_eq!(enum_keys, 221);
    }

    #[test]
    #[cfg(feature = "bundled")]
    fn looks_up_output_metadata() {
        let kinds = &bundled().kinds;
        let technology = &kinds["technology"];
        assert_eq!(technology.paths, ["common/technology"]);
        assert_eq!(technology.path_extension.as_deref(), Some(".txt"));
        assert_eq!(technology.name_field, None);
        let event = &kinds["event"];
        assert_eq!(event.paths, ["events"]);
        assert_eq!(event.name_field.as_deref(), Some("id"));
        assert!(!kinds.contains_key("unknown"));
        assert!(kinds["mod_descriptor"].paths.is_empty());
    }

    #[test]
    fn registry_field_can_be_a_keyword() {
        let source = "type[example] = { name_field = int }";
        let file = "example.cwt";
        let doc = reader::parse(source, file);
        let mut reader = reader::Reader {
            source,
            file,
            diagnostics: doc.diagnostics,
        };
        let node = reader.read(doc.nodes.into_iter().next().unwrap());

        assert_eq!(
            registry_kind(node).unwrap().name_field.as_deref(),
            Some("int")
        );
    }

    #[test]
    fn preserves_path_order_and_explicit_empty_name_field() {
        let source = r#"type[example] = {
            path = "game/common/first"
            path = "second"
            name_field = ""
            subtype[other] = { path = ignored }
        }"#;
        let file = "example.cwt";
        let doc = reader::parse(source, file);
        let mut reader = reader::Reader {
            file,
            source,
            diagnostics: doc.diagnostics,
        };
        let node = reader.read(doc.nodes.into_iter().next().unwrap());
        let kind = registry_kind(node).unwrap();
        assert_eq!(kind.paths, ["common/first", "second"]);
        assert_eq!(kind.name_field.as_deref(), Some(""));
    }
}
