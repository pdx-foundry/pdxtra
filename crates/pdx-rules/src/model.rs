use crate::{Expression, Operator, Rule, RuleOption, RuleValue, reader, resolve};
use pdxscript::cwt;
use std::{
    collections::{BTreeMap, BTreeSet},
    hash::{DefaultHasher, Hash, Hasher},
};

pub type Diagnostics = Vec<(String, cwt::Diagnostic)>;

#[derive(Debug, Clone)]
pub struct KeyFilter {
    pub operator: Operator,
    pub keys: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Subtype {
    pub name: String,
    pub group: Option<String>,
    pub key_filter: Option<KeyFilter>,
    pub push_scope: Option<String>,
    pub selector: Rule,
}

#[derive(Debug, Clone, Default)]
pub struct RegistryKind {
    pub scope_options: Vec<RuleOption>,
    pub source: Option<crate::RuleSource>,
    pub name: String,
    /// Game-relative directories in declaration order.
    pub paths: Vec<String>,
    pub path_strict: bool,
    pub path_file: Option<String>,
    pub path_extension: Option<String>,
    pub name_field: Option<String>,
    pub skip_root_key: Vec<Rule>,
    pub type_per_file: bool,
    pub unique: bool,
    pub starts_with: Option<String>,
    pub base_type: Option<String>,
    pub key_filter: Option<KeyFilter>,
    pub severity: Option<String>,
    pub localisation: Vec<Rule>,
    pub modifiers: Vec<Rule>,
    pub images: Vec<Rule>,
    pub swap_type: Vec<Rule>,
    pub subtypes: BTreeMap<String, Subtype>,
}

#[derive(Debug, Clone, Default)]
pub struct Rules {
    /// Fingerprint of the ordered source paths and text for local cache invalidation.
    /// A checkout can contain edits that its commit ID does not identify.
    pub source_fingerprint: u64,
    pub scopes: crate::ScopeTables,
    pub kinds: BTreeMap<String, RegistryKind>,
    pub bodies: BTreeMap<String, Vec<Rule>>,
    pub enums: BTreeMap<String, Vec<String>>,
    pub complex_enums: BTreeMap<String, Rule>,
    /// Sets named by value and value_set expressions, including sets without defaults.
    pub value_set_names: BTreeSet<String>,
    /// Value set name, then the names and name patterns that need no setter.
    pub values: BTreeMap<String, Vec<Rule>>,
    pub single_aliases: BTreeMap<String, Rule>,
    /// Category, then source spelling of the key (including dynamic keys).
    pub aliases: BTreeMap<String, BTreeMap<String, Vec<Rule>>>,
    pub macros: BTreeMap<String, Vec<Rule>>,
    pub rows: BTreeMap<String, Rule>,
    pub unions: BTreeMap<String, Rule>,
    /// Named tables retain their ordered, typed entries and annotations.
    pub tables: BTreeMap<String, Vec<Rule>>,
}

pub(crate) fn read(files: &[(&str, &str)]) -> (Vec<Rule>, Diagnostics) {
    let mut nodes = Vec::new();
    let mut diagnostics = Vec::new();
    for &(file, source) in files {
        let document = reader::parse(source, file);
        let mut reader = reader::Reader {
            file: file.into(),
            source,
            diagnostics: document.diagnostics,
        };
        nodes.extend(document.nodes.into_iter().map(|n| reader.read(n)));
        diagnostics.extend(reader.diagnostics.into_iter().map(|d| (file.to_owned(), d)));
    }
    (nodes, diagnostics)
}

fn collect_value_sets(rule: &Rule, sets: &mut BTreeSet<String>) {
    fn collect(expr: &Expression, sets: &mut BTreeSet<String>) {
        match expr {
            Expression::Value(name) | Expression::ValueSet(name) => {
                sets.insert(name.clone());
            }
            Expression::Alias { key, .. }
            | Expression::ValuePair { target: key, .. }
            | Expression::Template { reference: key, .. } => collect(key, sets),
            _ => {}
        }
    }

    if let Some(key) = &rule.key {
        collect(key, sets);
    }
    match &rule.value {
        RuleValue::Scalar(value) => collect(value, sets),
        RuleValue::Block(children) => {
            for child in children {
                collect_value_sets(child, sets);
            }
        }
    }
}

impl Rules {
    /// Files are in declaration order. Forward references may cross files.
    /// Reject the entire revision if any file fails parsing or resolution.
    pub fn load(files: &[(&str, &str)]) -> Result<Self, Diagnostics> {
        let (mut nodes, mut diagnostics) = read(files);
        resolve::resolve(&mut nodes, &[], &mut diagnostics);
        for section in nodes
            .iter()
            .filter(|node| node.literal_key() == Some("types"))
        {
            for field in section.children().iter().flat_map(Rule::children) {
                if let Some(path) = field.registry_path()
                    && (path.starts_with(['/', '\\'])
                        || path.contains(':')
                        || path.split(['/', '\\']).any(|part| part == ".."))
                {
                    diagnostics.push((field.file.to_string(), cwt::Diagnostic {
                        kind: "invalid-path".into(),
                        message: format!("Expected a game-relative directory without parent components, found '{path}'"),
                        span: field.span,
                    }));
                }
            }
        }
        diagnostics.sort_by(|(a, x), (b, y)| (a, x.span.start).cmp(&(b, y.span.start)));
        if !diagnostics.is_empty() {
            return Err(diagnostics);
        }
        let mut fingerprint = DefaultHasher::new();
        files.hash(&mut fingerprint);
        let mut rules = Self {
            source_fingerprint: fingerprint.finish(),
            ..Self::default()
        };
        for node in nodes {
            collect_value_sets(&node, &mut rules.value_set_names);
            match &node.key {
                Some(Expression::Alias {
                    category, spelling, ..
                }) => {
                    rules
                        .aliases
                        .entry(category.clone())
                        .or_default()
                        .entry(spelling.clone())
                        .or_default()
                        .push(node);
                }
                Some(Expression::Macro(name)) => {
                    rules.macros.entry(name.clone()).or_default().push(node)
                }
                Some(Expression::SingleAlias(name)) => {
                    rules.single_aliases.insert(name.clone(), node);
                }
                Some(Expression::Literal(section)) => match section.as_str() {
                    "types" => {
                        for kind in node.into_children().into_iter().filter_map(registry_kind) {
                            rules.kinds.insert(kind.name.clone(), kind);
                        }
                    }
                    "enums" | "rows" | "unions" => {
                        for entry in node.into_children() {
                            match &entry.key {
                                Some(Expression::Enum(name)) => {
                                    rules.enums.entry(name.clone()).or_default().extend(
                                        entry
                                            .children()
                                            .iter()
                                            .filter_map(Rule::literal_value)
                                            .map(str::to_owned),
                                    )
                                }
                                Some(Expression::ComplexEnum(name)) => {
                                    rules.complex_enums.insert(name.clone(), entry);
                                }
                                Some(Expression::Row(name)) => {
                                    rules.rows.insert(name.clone(), entry);
                                }
                                Some(Expression::Union(name)) => {
                                    rules.unions.insert(name.clone(), entry);
                                }
                                _ => {}
                            }
                        }
                    }
                    "values" => {
                        for entry in node.into_children() {
                            if let Some(Expression::Value(name)) = &entry.key {
                                rules
                                    .values
                                    .entry(name.clone())
                                    .or_default()
                                    .extend(entry.into_children());
                            }
                        }
                    }
                    name if resolve::table(name) => rules
                        .tables
                        .entry(section.clone())
                        .or_default()
                        .extend(node.into_children()),
                    _ => rules.bodies.entry(section.clone()).or_default().push(node),
                },
                _ => unreachable!("unknown sections removed by resolution"),
            }
        }
        rules.scopes = crate::ScopeTables::read(&rules.tables);
        Ok(rules)
    }
}

impl Rule {
    fn registry_path(&self) -> Option<&str> {
        if self.literal_key() != Some("path") {
            return None;
        }
        let value = self.literal_value()?;
        Some(value.strip_prefix("game/").unwrap_or(value))
    }

    pub fn literal_value(&self) -> Option<&str> {
        match &self.value {
            RuleValue::Scalar(Expression::Literal(name)) => Some(name),
            _ => None,
        }
    }

    fn into_children(self) -> Vec<Rule> {
        match self.value {
            RuleValue::Block(nodes) => nodes,
            _ => Vec::new(),
        }
    }

    fn key_filter(&self) -> Option<KeyFilter> {
        self.options.iter().find_map(|o| match o {
            RuleOption::TypeKeyFilter(operator, keys) => Some(KeyFilter {
                operator: *operator,
                keys: keys.clone(),
            }),
            _ => None,
        })
    }
}

pub(crate) fn registry_kind(mut node: Rule) -> Option<RegistryKind> {
    let Expression::Type(name) = node.key.as_ref()? else {
        return None;
    };
    let mut kind = RegistryKind {
        source: Some((&node).into()),
        name: name.clone(),
        key_filter: node.key_filter(),
        ..Default::default()
    };
    for option in &node.options {
        if let RuleOption::Severity(s) = option {
            kind.severity = Some(s.clone());
        }
    }
    kind.scope_options = std::mem::take(&mut node.options)
        .into_iter()
        .filter(|o| {
            matches!(
                o,
                RuleOption::PushScope(_)
                    | RuleOption::ReplaceScopes(_)
                    | RuleOption::ReplaceScope(_)
            )
        })
        .collect();
    for field in node.into_children() {
        if let Some(Expression::Subtype(conditions)) = &field.key {
            let name = conditions[0].name.clone();
            let mut subtype = Subtype {
                name: name.clone(),
                group: None,
                push_scope: None,
                key_filter: field.key_filter(),
                selector: field,
            };
            for option in &subtype.selector.options {
                match option {
                    RuleOption::Group(g) => subtype.group = Some(g.clone()),
                    RuleOption::PushScope(s) => subtype.push_scope = Some(s.clone()),
                    _ => {}
                }
            }
            kind.subtypes.insert(name, subtype);
            continue;
        }
        let value = field.literal_value();
        match field.literal_key() {
            Some("path") => {
                if let Some(path) = field.registry_path() {
                    kind.paths.push(path.into());
                }
            }
            Some("path_strict") => kind.path_strict = value == Some("yes"),
            Some("path_file") => kind.path_file = value.map(String::from),
            Some("path_extension") => kind.path_extension = value.map(String::from),
            Some("name_field") => kind.name_field = value.map(String::from),
            Some("type_per_file") => kind.type_per_file = value == Some("yes"),
            Some("unique") => kind.unique = value == Some("yes"),
            Some("starts_with") => kind.starts_with = value.map(String::from),
            Some("base_type") => kind.base_type = value.map(String::from),
            Some("severity") => kind.severity = value.map(String::from),
            Some("skip_root_key") => kind.skip_root_key.push(field),
            Some("localisation") => kind.localisation.push(field),
            Some("modifiers") => kind.modifiers.push(field),
            Some("images") => kind.images.push(field),
            Some("swap_type") => kind.swap_type.push(field),
            _ => {}
        }
    }
    Some(kind)
}

impl RegistryKind {
    /// Outer to inner containers around the definitions in a plain file.
    pub fn root_keys(&self) -> impl Iterator<Item = &str> {
        self.skip_root_key.iter().flat_map(|skip| {
            let levels = if skip.children().is_empty() {
                std::slice::from_ref(skip)
            } else {
                skip.children()
            };
            levels.iter().filter_map(Rule::literal_value)
        })
    }

    /// Whether a project-relative plain file can define items of this kind.
    pub fn matches_path(&self, path: &std::path::Path) -> bool {
        let Some(dir) = path.parent() else {
            return false;
        };
        self.base_type.is_none()
            && self
                .path_file
                .as_ref()
                .is_none_or(|file| path.file_name().is_some_and(|f| f == file.as_str()))
            && self.path_extension.as_ref().is_none_or(|ext| {
                path.extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case(ext.trim_start_matches('.')))
            })
            && (if self.paths.is_empty() {
                self.path_file.is_some() || self.path_extension.is_some()
            } else {
                self.paths.iter().any(|p| {
                    if self.path_strict {
                        dir == std::path::Path::new(p)
                    } else {
                        dir.starts_with(p)
                    }
                })
            })
    }
}
