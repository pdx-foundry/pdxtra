use std::{collections::BTreeMap, fs, io, path::Path};

use pdx_analysis::{Argument, syntax_diagnostics};
use serde::{Deserialize, Serialize};

use super::Input;

#[derive(Serialize, Deserialize)]
struct Baseline {
    identity: String,
    rows: Vec<Row>,
}

#[derive(Serialize, Deserialize)]
struct Row {
    #[serde(flatten)]
    key: Key,
    class: Option<Defect>,
    link: Option<String>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    path: String,
    line: usize,
    code: String,
    arguments: Vec<Symbol>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
enum Symbol {
    Id(String),
    FieldName(String),
    ScopeType(String),
}

#[derive(Serialize, Deserialize)]
enum Defect {
    #[serde(rename = "input-defect")]
    Input,
    #[serde(rename = "rule-defect")]
    Rule,
    #[serde(rename = "tool-defect")]
    Tool,
}

fn collect(root: &Path, dir: &Path, keys: &mut Vec<Key>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            collect(root, &path, keys)?;
            continue;
        }
        if !kind.is_file()
            || !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
        {
            continue;
        }
        let relative = path.strip_prefix(root).unwrap();
        let source = fs::read_to_string(&path)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", relative.display())))?;
        for diagnostic in syntax_diagnostics(relative, &source) {
            let start = diagnostic.location.range.start;
            let line = 1 + source.as_bytes()[..start]
                .iter()
                .filter(|&&b| b == b'\n')
                .count();
            keys.push(Key {
                path: relative.to_string_lossy().replace('\\', "/"),
                line,
                code: diagnostic.code.as_str().into(),
                arguments: diagnostic
                    .arguments
                    .into_iter()
                    .map(|arg| match arg {
                        Argument::Id(id) => Symbol::Id(id),
                        Argument::FieldName(name) => Symbol::FieldName(name),
                        Argument::ScopeType(scope) => Symbol::ScopeType(scope),
                    })
                    .collect(),
            });
        }
    }
    Ok(())
}

pub fn check(input: &Input, dir: &Path, write: bool) -> io::Result<bool> {
    let file = dir.join(format!("{}.json", input.id));
    let baseline: Baseline = match fs::read(&file) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if write && e.kind() == io::ErrorKind::NotFound => Baseline {
            identity: input.identity.clone(),
            rows: vec![],
        },
        Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", file.display()))),
    };
    if !write && baseline.identity != input.identity {
        eprintln!("{}: inputs changed", input.id);
        return Ok(false);
    }
    let mut keys = vec![];
    for folder in [
        "common",
        "events",
        "map",
        "prescripted_countries",
        "unchecked_defines",
    ] {
        let path = input.root.join(folder);
        if path.try_exists()? {
            collect(&input.root, &path, &mut keys)?;
        }
    }
    keys.sort();
    // Different repairs on one line can have identical keys. Match each once.
    let mut expected = BTreeMap::new();
    for row in baseline.rows.into_iter().rev() {
        expected
            .entry(row.key)
            .or_insert_with(Vec::new)
            .push((row.class, row.link));
    }
    let mut rows = vec![];
    let mut passed = true;
    for key in keys {
        let review = expected.get_mut(&key).and_then(Vec::pop);
        let problem = match &review {
            None => Some("unexpected"),
            Some((None, _)) => Some("unclassified"),
            Some((Some(Defect::Tool), link))
                if !link.as_deref().is_some_and(|s| {
                    s.starts_with("https://linear.app/") && s.contains("/issue/")
                }) =>
            {
                Some("missing Linear issue")
            }
            Some((Some(Defect::Rule), link))
                if !link.as_deref().is_some_and(|s| {
                    s.starts_with("https://github.com/") && s.contains("/pull/")
                }) =>
            {
                Some("missing upstream pull request")
            }
            _ => None,
        };
        if !write && let Some(problem) = problem {
            eprintln!("{}: {problem} {}", input.id, serde_json::to_string(&key)?);
            passed = false;
        }
        let (class, link) = review.unwrap_or_default();
        rows.push(Row { key, class, link });
    }
    if write {
        let updated = Baseline {
            identity: input.identity.clone(),
            rows,
        };
        fs::write(file, serde_json::to_string_pretty(&updated)? + "\n")?;
    } else {
        for (key, remaining) in expected {
            for _ in remaining {
                eprintln!("{}: missing {}", input.id, serde_json::to_string(&key)?);
                passed = false;
            }
        }
    }
    Ok(passed)
}
