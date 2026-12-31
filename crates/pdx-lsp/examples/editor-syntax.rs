//! Emit the compiler's structural ranges for editor conformance tests.
//! IDEA documents omit the BOM and normalize line endings before parsing.
use pdx_analysis::{Database, File, parse};
use serde_json::json;
use std::{env, fs, io, path::PathBuf};

fn main() -> io::Result<()> {
    let db = Database::default();
    for path in env::args_os().skip(1).map(PathBuf::from) {
        let text = fs::read_to_string(&path)?;
        let text = text
            .strip_prefix('\u{feff}')
            .unwrap_or(&text)
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        let file = File::new(&db, path.clone(), text.as_str().into());
        let tree = parse(&db, file);
        let mut utf16 = vec![0; text.len() + 1];
        let mut units = 0;
        for (start, ch) in text.char_indices() {
            utf16[start] = units;
            units += ch.len_utf16();
        }
        utf16[text.len()] = units;
        let nodes: Vec<_> = tree
            .syntax()
            .descendants()
            .skip(1)
            .map(|node| {
                let range: std::ops::Range<usize> = node.text_range().into();
                json!([
                    format!("{:?}", node.kind()),
                    utf16[range.start],
                    utf16[range.end]
                ])
            })
            .collect();
        // Include the compiler's actual token boundaries. A formatting pass
        // can change the meaning of a native word by adding a single space.
        let tokens: Vec<_> = tree
            .syntax()
            .descendants_with_tokens()
            .filter_map(|element| element.into_token())
            .filter(|token| !token.text().trim().is_empty())
            .map(|token| json!([format!("{:?}", token.kind()), token.text()]))
            .collect();
        println!(
            "{}",
            json!({
                "file": path, "text": text, "nodes": nodes, "tokens": tokens,
                "valid": tree.error().is_none() && tree.diagnostics().is_empty()
            })
        );
    }
    Ok(())
}
