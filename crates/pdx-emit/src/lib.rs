//! Render generated scripts and pass through the paths of files to copy.
use std::fmt::Write;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
};

use pdx_analysis::{CheckedMod, Item, Location, ScriptDefaults};
use pdxscript::script::syntax::{Function as ScriptFunction, Kind, SyntaxNode};
use rowan::WalkEvent;

pub struct RenderedMod {
    /// Generated scripts and localization, keyed by destination.
    pub files: BTreeMap<PathBuf, Vec<u8>>,
    /// Files to stream from the project root at write time.
    pub copies: Vec<PathBuf>,
}

pub fn render(checked: CheckedMod<'_>) -> RenderedMod {
    let mut files = BTreeMap::new();
    let plan = checked.output();
    let edits = ScriptEdits {
        blocks: &plan.script_blocks,
        event_ids: &plan.event_ids,
        keys: &plan.localization.replacements,
        omitted: &plan.localization.omitted,
    };
    for (path, section) in &plan.localization.files {
        let mut text = format!("\u{feff}{}:\n", section.language);
        for (key, value) in &section.entries {
            writeln!(text, " {key}:0 \"{value}\"").unwrap();
        }
        files.insert(path.clone(), text.into_bytes());
    }
    for (path, items) in plan.generated {
        files.insert(
            path.clone(),
            render_file(items.iter().map(AsRef::as_ref), edits).into_bytes(),
        );
    }
    let copies = checked
        .output()
        .copies
        .file_paths()
        .map(PathBuf::from)
        .collect();
    RenderedMod { files, copies }
}

#[derive(Clone, Copy)]
struct ScriptEdits<'a> {
    blocks: &'a HashSet<Location>,
    event_ids: &'a HashMap<Location, String>,
    keys: &'a HashMap<Location, String>,
    omitted: &'a HashSet<Location>,
}

impl ScriptEdits<'_> {
    fn omits(&self, item: &Item, node: &SyntaxNode) -> bool {
        item.is_event_scope_declaration(node)
            || (!self.omitted.is_empty()
                && self
                    .omitted
                    .contains(&item.origin_at(node.text_range().into()).source))
    }

    fn replacement(&self, item: &Item, node: &SyntaxNode) -> Option<&str> {
        if node.kind() == Kind::Scalar
            && !self.event_ids.is_empty()
            && let Some(id) = self
                .event_ids
                .get(&item.origin_at(node.text_range().into()).source)
        {
            return Some(id);
        }
        if self.keys.is_empty()
            || (node.kind() != Kind::Block && node.first_token()?.kind() != Kind::Quoted)
        {
            return None;
        }
        self.keys
            .get(&item.origin_at(node.text_range().into()).source)
            .map(String::as_str)
    }
}

fn render_file<'a>(items: impl Iterator<Item = &'a Item>, edits: ScriptEdits<'_>) -> String {
    let mut text = String::new();
    let mut indent = String::new();
    let mut roots = &[][..];
    for item in items {
        let next = item
            .emission
            .as_ref()
            .map_or(&[][..], |e| e.roots.as_slice());
        switch_roots(&mut text, &mut indent, roots, next);
        write_item(&mut text, &mut indent, item, edits);
        roots = next;
    }
    switch_roots(&mut text, &mut indent, roots, &[]);
    text
}

// Keep common containers open without reordering declarations or variable bindings.
fn switch_roots(text: &mut String, indent: &mut String, current: &[String], next: &[String]) {
    let shared = current.iter().zip(next).take_while(|(a, b)| a == b).count();
    for _ in &current[shared..] {
        indent.truncate(indent.len() - 4);
        writeln!(text, "{indent}}}").unwrap();
    }
    for root in &next[shared..] {
        writeln!(text, "{indent}{root} = {{").unwrap();
        indent.push_str("    ");
    }
}

// Walk iteratively so deeply nested scripts do not consume the call stack.
fn write_item(text: &mut String, indent: &mut String, item: &Item, edits: ScriptEdits<'_>) {
    use Kind::*;
    use WalkEvent::{Enter, Leave};

    let plan = item.emission.as_deref();
    let body_only = plan.is_some_and(|p| p.body_only);
    let root = item.syntax();
    if let Some(function) = ScriptFunction::cast(root.clone()) {
        write_function(text, &function, item, edits);
        return;
    }
    let mut walk = root.preorder();
    while let Some(event) = walk.next() {
        match event {
            Enter(node) => {
                if node.kind() == Entry && edits.omits(item, &node) {
                    walk.skip_subtree();
                    continue;
                }
                let parent = node.parent().map(|n| n.kind());
                if node == root && body_only {
                    continue;
                }
                if node.kind() == Entry && node == root {
                    text.push_str(indent);
                }
                if matches!(parent, Some(Block | Region))
                    && !matches!(node.kind(), MissingRBrace | Error)
                {
                    text.push_str(indent);
                }
                match node.kind() {
                    Entry => {
                        let replacement =
                            plan.and_then(|p| p.key.as_ref()).filter(|_| node == root);
                        let entry = pdxscript::script::syntax::Entry::cast(node).unwrap();
                        if let Some(key) = replacement {
                            text.push_str(key);
                        } else {
                            text.push_str(&entry.key().unwrap().syntax().text().to_string());
                        }
                        text.push(' ');
                        let op = entry.operator();
                        text.push_str(op.as_ref().map_or("=", |op| op.syntax().text()));
                        text.push(' ');
                    }
                    Scalar if parent != Some(Key) => {
                        if let Some(key) = edits.replacement(item, &node) {
                            text.push_str(key);
                        } else {
                            text.push_str(&node.text().to_string());
                        }
                        text.push(if parent == Some(HeadedBlock) {
                            ' '
                        } else {
                            '\n'
                        });
                    }
                    Block if let Some(key) = edits.replacement(item, &node) => {
                        writeln!(text, "{key}").unwrap();
                        walk.skip_subtree();
                    }
                    Block if is_script_block(item, &node, edits) => {
                        write_tokens(text, &node, item, edits, &ScriptDefaults::default());
                        text.push('\n');
                        walk.skip_subtree();
                    }
                    Block | Region => {
                        let outer = node.parent().as_ref() == Some(&root);
                        if !(outer && body_only) {
                            text.push_str(node.first_token().unwrap().text());
                            text.push('\n');
                            indent.push_str("    ");
                        }
                        if outer && let Some(field) = plan.and_then(|p| p.name_entry()) {
                            writeln!(text, "{indent}{}", field.syntax().text()).unwrap();
                        }
                    }
                    RawRegion => {
                        // Unbalanced conditional bodies are opaque script text.
                        text.push_str(&node.text().to_string());
                        text.push('\n');
                    }
                    _ => {}
                }
            }
            Leave(node) if matches!(node.kind(), Block | Region) => {
                if node.kind() == Block
                    && (is_script_block(item, &node, edits)
                        || edits.replacement(item, &node).is_some())
                {
                    continue;
                }
                if body_only && node.parent().as_ref() == Some(&root) {
                    continue;
                }
                indent.truncate(indent.len() - 4);
                text.push_str(indent);
                text.push_str(if node.kind() == Block { "}\n" } else { "]\n" });
            }
            _ => {}
        }
    }
}

// Remove augmented metadata while keeping the layout of native regions
// whose braces need not balance independently.
fn write_function(
    text: &mut String,
    function: &ScriptFunction,
    item: &Item,
    edits: ScriptEdits<'_>,
) {
    let defaults = ScriptDefaults::from_function_with(function, |node| {
        edits.replacement(item, node).map(str::to_owned)
    });
    write!(text, "{} = ", function.name().unwrap().text()).unwrap();
    let body = function.body().unwrap();
    write_tokens(text, body.syntax(), item, edits, &defaults);
    text.push('\n');
}

fn is_script_block(item: &Item, node: &SyntaxNode, edits: ScriptEdits<'_>) -> bool {
    !edits.blocks.is_empty()
        && edits
            .blocks
            .contains(&item.origin_at(node.text_range().into()).source)
}

// Format inside-out so a nested script call is itself quoted before its caller.
fn write_tokens(
    text: &mut String,
    body: &SyntaxNode,
    item: &Item,
    edits: ScriptEdits<'_>,
    defaults: &ScriptDefaults,
) {
    let mut starts = Vec::new();
    let mut walk = body.preorder_with_tokens();
    while let Some(event) = walk.next() {
        let WalkEvent::Enter(element) = event else {
            continue;
        };
        // An unclosed block ends in a zero-width repair node at EOF.
        let (kind, mut raw) = match &element {
            rowan::NodeOrToken::Node(n) if n.kind() == Kind::MissingRBrace => (Kind::RBrace, "}"),
            rowan::NodeOrToken::Node(node) => {
                if !matches!(node.kind(), Kind::Scalar | Kind::Block) {
                    continue;
                }
                let Some(key) = edits.replacement(item, node) else {
                    continue;
                };
                walk.skip_subtree();
                (node.kind(), key)
            }
            rowan::NodeOrToken::Token(token) => {
                if token.kind() == Kind::Whitespace
                    && token
                        .next_token()
                        .is_some_and(|next| matches!(next.kind(), Kind::As | Kind::Colon))
                {
                    continue;
                }
                (token.kind(), token.text())
            }
        };
        let parent = element.parent().unwrap();
        if matches!(parent.kind(), Kind::ScopeCast | Kind::RegistryMarker) {
            continue;
        }
        let script_brace =
            matches!(kind, Kind::LBrace | Kind::RBrace) && is_script_block(item, &parent, edits);
        if script_brace && kind == Kind::RBrace {
            let inner = text.split_off(starts.pop().unwrap());
            write_quoted(text, &inner);
            continue;
        }
        if let Some(&start) = starts.last() {
            if matches!(kind, Kind::Whitespace | Kind::Comment | Kind::Semicolon) {
                continue;
            }
            if text.len() != start {
                text.push(' ');
            }
        }
        if script_brace {
            starts.push(text.len());
            continue;
        }
        let normalized;
        if !starts.is_empty() && kind == Kind::NativeMath && raw.contains(['\r', '\n']) {
            normalized = raw.replace(['\r', '\n'], " ");
            raw = &normalized;
        }
        defaults.write_token(kind, raw, |part| text.push_str(part));
        // A replaced closing brace or quote may have separated two words.
        if starts.is_empty()
            && let rowan::NodeOrToken::Node(node) = element
            && matches!(kind, Kind::Block | Kind::Scalar)
            && node
                .last_token()
                .and_then(|t| t.next_token())
                .is_some_and(|t| t.kind() == Kind::Word)
        {
            text.push(' ');
        }
    }
}

// Stellaris decodes both escapes once per enclosing quoted argument.
fn write_quoted(text: &mut String, inner: &str) {
    text.push('"');
    for ch in inner.chars() {
        if matches!(ch, '"' | '\\') {
            text.push('\\');
        }
        text.push(ch);
    }
    text.push('"');
}

#[cfg(test)]
mod tests;
