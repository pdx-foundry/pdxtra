//! Render generated scripts and pass through the paths of files to copy.
use std::{collections::BTreeMap, path::PathBuf};

use pdx_analysis::{CheckedMod, Item};
use pdxscript::script::syntax::Kind;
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
        let mut text = String::new();
        for item in items {
            write_item(&mut text, item);
        }
        files.insert(path.clone(), text.into_bytes());
    }
    let copies = checked
        .output()
        .copies
        .file_paths()
        .map(PathBuf::from)
        .collect();
    RenderedMod { files, copies }
}

// Walk iteratively so deeply nested scripts do not consume the call stack.
fn write_item(text: &mut String, item: &Item) {
    use Kind::*;
    use WalkEvent::{Enter, Leave};

    let mut indent = String::new();
    for event in item.syntax().preorder() {
        match event {
            Enter(node) => {
                let parent = node.parent().map(|n| n.kind());
                if matches!(parent, Some(Block | Region))
                    && !matches!(node.kind(), MissingRBrace | Error)
                {
                    text.push_str(&indent);
                }
                match node.kind() {
                    Entry => {
                        let entry = pdxscript::script::syntax::Entry::cast(node).unwrap();
                        text.push_str(&entry.key().unwrap().syntax().text().to_string());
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
                        text.push_str(node.first_token().unwrap().text());
                        text.push('\n');
                        indent.push_str("    ");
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
                indent.truncate(indent.len() - 4);
                text.push_str(&indent);
                text.push_str(if node.kind() == Block { "}\n" } else { "]\n" });
            }
            _ => {}
        }
    }
}
