//! Resolve the native shape once, before indexing or rendering a declaration.
use super::{event_names, modules, native_keys, plain};
use pdx_rules::{KeyFilter, Operator, RegistryKind};
use pdxscript::script::{
    Mode, is_quotable_content, parse_syntax,
    syntax::{Block, Entry, Kind, SyntaxNode, Value},
};
use std::path::{Path, PathBuf};

/// Native layout of one declaration in the generated file.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Emission {
    /// Ordered enclosing blocks shared with adjacent definitions.
    pub roots: Vec<String>,
    /// Replacement for the source key, if required.
    pub key: Option<String>,
    /// Field and game ID to insert at the start of the body.
    insert_name: Option<rowan::GreenNode>,
    /// The file itself is the definition. Write just its contents.
    pub body_only: bool,
    pub(super) event: bool,
}

impl Emission {
    /// The generated ID field shared by subtype selection, checking and rendering.
    pub fn name_entry(&self) -> Option<Entry> {
        Entry::cast(SyntaxNode::new_root(self.insert_name.clone()?))
    }
}

fn name_entry(field: &str, id: &str) -> Result<rowan::GreenNode, String> {
    let text = if is_quotable_content(id) {
        format!(r#"{field} = "{id}""#)
    } else {
        format!("{field} = {id}")
    };
    let parsed = parse_syntax(&text, Mode::Plain);
    if parsed.error().is_none()
        && parsed.diagnostics().is_empty()
        && let Some(entry) = parsed.root().entries().next()
        && matches!(entry.value(), Some(Value::Scalar(s)) if plain::text(s.syntax()) == id)
    {
        return Ok(entry.syntax().green().into_owned());
    }
    Err(format!("an ID representable as the '{field}' field"))
}

pub(super) fn destination(kind: &RegistryKind, stem: &str) -> Option<PathBuf> {
    let dir = Path::new(kind.paths.first()?);
    if let Some(file) = &kind.path_file {
        return modules::portable_stem(file, 0).then(|| dir.join(file));
    }
    let extension = kind
        .path_extension
        .as_deref()
        .unwrap_or("txt")
        .trim_start_matches('.');
    let file = format!("{stem}.{extension}");
    (modules::portable_stem(stem, extension.len() + 1) && modules::portable_stem(&file, 0))
        .then(|| dir.join(file))
}

fn required_key(filter: &KeyFilter) -> Option<&str> {
    if filter.operator == Operator::Assign {
        return filter.keys.first().map(String::as_str);
    }
    None
}

fn selected_key<'a>(
    kind: &'a RegistryKind,
    subtype: Option<&str>,
) -> Result<Option<&'a str>, String> {
    if let Some(name) = subtype {
        return kind
            .subtypes
            .get(name)
            .and_then(|sub| sub.key_filter.as_ref())
            .and_then(required_key)
            .map(Some)
            .ok_or_else(|| format!("a subtype of '{}' with a native key", kind.name));
    }
    if let Some(key) = kind.key_filter.as_ref().and_then(required_key) {
        return Ok(Some(key));
    }
    // Other subtypes classify the author's key and must not replace it.
    if kind.name_field.is_none() {
        return Ok(None);
    }
    Ok(kind
        .subtypes
        .values()
        .filter_map(|sub| {
            Some((
                sub.selector.span.start,
                required_key(sub.key_filter.as_ref()?)?,
            ))
        })
        .min_by_key(|(offset, _)| *offset)
        .map(|(_, key)| key))
}

pub(super) fn plan(
    kind: &RegistryKind,
    key: &str,
    marker: Option<&str>,
    block: Option<&Block>,
) -> Result<Emission, String> {
    if kind.base_type.is_some() {
        return Err("a top-level kind instead of a nested swap".into());
    }
    if kind.paths.is_empty() {
        return Err("a registry kind with an output directory".into());
    }
    let mut plan = Emission {
        roots: kind.root_keys().map(String::from).collect(),
        body_only: kind.type_per_file,
        event: kind.name == "event",
        ..Default::default()
    };
    if plan.roots.iter().any(|root| root == "any") {
        return Err("a registry kind with a named root block".into());
    }
    let Some(marker) = marker else {
        return Ok(plan);
    };
    let subtype = marker.split_once('.').map(|(_, sub)| sub);

    if plan.event {
        // Preserve the existing 'country_event: event' marker.
        if marker == "event" && native_keys(kind).any(|native| native == key) {
            return Ok(plan);
        }
        if !event_names::is_name(key) || !native_keys(kind).any(|native| native == marker) {
            return Err("an event name and a native event type".into());
        }
        let id = block.and_then(|body| plain::id(kind, marker, body.entries()));
        if id.is_none_or(|id| !event_names::is_game_id(&id)) {
            return Err(
                "an explicit 'id' field such as 'id = resonance.100' on the named event".into(),
            );
        }
        plan.key = Some(marker.to_owned());
        return Ok(plan);
    }
    let Some(body) = block else {
        return Err("a block for the marked definition".into());
    };
    if (kind.type_per_file || kind.name_field.is_some())
        && body
            .syntax()
            .parent()
            .is_some_and(|node| node.kind() == Kind::HeadedBlock)
    {
        return Err("a definition body beginning with '{'".into());
    }
    let required = selected_key(kind, subtype)?;
    if let Some(field) = &kind.name_field {
        if field.is_empty() || field == "-" {
            return Err("a native declaration for this anonymous kind".into());
        }
        plan.key = Some(required.unwrap_or(&kind.name).to_owned());
        let mut supplied = false;
        for entry in body.entries().filter(|e| {
            e.key()
                .is_some_and(|k| plain::text(k.syntax()).eq_ignore_ascii_case(field))
        }) {
            if !entry.operator().is_some_and(|op| op.syntax().text() == "=")
                || !matches!(entry.value(), Some(Value::Scalar(s)) if plain::text(s.syntax()) == key)
            {
                return Err(format!("'{field} = \"{key}\"' to match the marker ID"));
            }
            supplied = true;
        }
        if !supplied {
            plan.insert_name = Some(name_entry(field, key)?);
        }
    } else {
        plan.key = required.map(String::from);
    }
    if !plain::matches_key(kind, plan.key.as_deref().unwrap_or(key)) {
        return Err(format!("a key allowed by '{}'", kind.name));
    }
    Ok(plan)
}
