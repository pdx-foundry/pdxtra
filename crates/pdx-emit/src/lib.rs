//! Render generated scripts and pass through the paths of files to copy.
use std::fmt::Write;
use std::{collections::BTreeMap, path::PathBuf};

use pdx_analysis::{CheckedMod, Item};
use pdxscript::script::syntax::{Function as ScriptFunction, Kind};
use rowan::WalkEvent;

pub struct RenderedMod {
    /// Generated scripts, keyed by destination.
    pub files: BTreeMap<PathBuf, Vec<u8>>,
    /// Files to stream from the project root at write time.
    pub copies: Vec<PathBuf>,
}

pub fn render(checked: CheckedMod<'_>) -> RenderedMod {
    let mut files = BTreeMap::new();
    for (path, items) in checked.output().generated {
        files.insert(
            path.clone(),
            render_file(items.iter().map(AsRef::as_ref)).into_bytes(),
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

fn render_file<'a>(items: impl Iterator<Item = &'a Item>) -> String {
    let mut text = String::new();
    let mut indent = String::new();
    let mut roots = &[][..];
    for item in items {
        let next = item
            .emission
            .as_ref()
            .map_or(&[][..], |e| e.roots.as_slice());
        switch_roots(&mut text, &mut indent, roots, next);
        write_item(&mut text, &mut indent, item);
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
fn write_item(text: &mut String, indent: &mut String, item: &Item) {
    use Kind::*;
    use WalkEvent::{Enter, Leave};

    let plan = item.emission.as_deref();
    let body_only = plan.is_some_and(|p| p.body_only);
    let root = item.syntax();
    if let Some(function) = ScriptFunction::cast(root.clone()) {
        write_function(text, &function);
        return;
    }
    let mut walk = root.preorder();
    while let Some(event) = walk.next() {
        match event {
            Enter(node) => {
                if node.kind() == Entry && item.is_event_scope_declaration(&node) {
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
                        text.push_str(&node.text().to_string());
                        text.push(if parent == Some(HeadedBlock) {
                            ' '
                        } else {
                            '\n'
                        });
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
fn write_function(text: &mut String, function: &ScriptFunction) {
    let defaults: BTreeMap<_, _> = function
        .parameters()
        .filter_map(|parameter| {
            Some((
                parameter.name()?.text().to_owned(),
                parameter.default_value()?.syntax().text().to_string(),
            ))
        })
        .collect();
    write!(text, "{} = ", function.name().unwrap().text()).unwrap();
    let body = function.body().unwrap();
    for token in body
        .syntax()
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
    {
        if token
            .parent()
            .is_some_and(|node| matches!(node.kind(), Kind::ScopeCast | Kind::RegistryMarker))
        {
            continue;
        }
        if token.kind() == Kind::Whitespace
            && token
                .next_token()
                .is_some_and(|next| matches!(next.kind(), Kind::As | Kind::Colon))
        {
            continue;
        }
        let raw = token.text();
        if defaults.is_empty()
            || !matches!(
                token.kind(),
                Kind::Word | Kind::Quoted | Kind::NativeMath | Kind::RawText
            )
        {
            text.push_str(raw);
            continue;
        }
        let mut start = 0;
        let mut quote = false;
        for (span, name, fallback) in pdx_analysis::script_substitutions(raw) {
            let Some(value) = defaults.get(name).filter(|_| fallback.is_none()) else {
                continue;
            };
            // Keep a quoted default inside the substitution's string. A bare
            // word needs its own quotes when the default contains spaces.
            if token.kind() == Kind::Word && value.starts_with('"') && !quote {
                text.push('"');
                quote = true;
            }
            let end = span.end - 1;
            text.push_str(&raw[start..end]);
            text.push('|');
            text.push_str(pdx_analysis::scalar_contents(value));
            start = end;
        }
        text.push_str(&raw[start..]);
        if quote {
            text.push('"');
        }
    }
    text.push('\n');
}

#[cfg(test)]
mod tests;
