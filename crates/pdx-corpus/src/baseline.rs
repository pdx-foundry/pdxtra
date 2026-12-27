use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
    path::Path,
};

use pdx_analysis::{
    Argument, Database, File, Project, ScriptInferenceCoverage, ScriptVerificationCoverage,
    definitions, diagnostics, parse,
};
use serde::{Deserialize, Serialize};

use std::time::{Duration, Instant};

use super::Input;

#[derive(Serialize, Deserialize)]
struct Baseline {
    identity: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    providers: Vec<String>,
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
    ExpectedKind(String),
    ActualKind(String),
    SuggestedId(String),
    Id(String),
    FieldName(String),
    ExpectedForm(String),
    ScopeType(String),
    ScopeSlot(String),
    Library(String),
    SuggestedKind(String),
}

#[derive(Serialize, Deserialize)]
enum Defect {
    #[serde(rename = "input-defect")]
    Input,
    #[serde(rename = "rule-defect")]
    Rule,
    #[serde(rename = "tool-defect")]
    Tool,
    #[serde(rename = "other-mod")]
    OtherMod,
    #[serde(rename = "unresolved")]
    Unresolved,
}

fn is_linear_issue(link: &str) -> bool {
    link.strip_prefix("https://linear.app/")
        .and_then(|path| path.split_once("/issue/"))
        .is_some_and(|(workspace, issue)| {
            !workspace.is_empty() && issue.starts_with(char::is_alphanumeric)
        })
}

fn is_workshop_page(link: &str) -> bool {
    link.strip_prefix("https://steamcommunity.com/sharedfiles/filedetails/?id=")
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

#[derive(Default)]
pub(super) struct Scan {
    keys: Vec<Key>,
    pub db: Database,
    pub files: Vec<File>,
    parse_time: Duration,
    localization_files: usize,
    languages: BTreeMap<String, HashSet<String>>,
}

pub(super) fn scripts(
    input: &Input,
    mut visit: impl FnMut(&Path, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    for folder in [
        "common",
        "events",
        "flags",
        "map",
        "prescripted_countries",
        "unchecked_defines",
    ] {
        let path = input.root.join(folder);
        if path.try_exists()? {
            visit_files(&input.root, &path, &mut visit)?;
        }
    }
    Ok(())
}

fn visit_files(
    root: &Path,
    dir: &Path,
    visit: &mut impl FnMut(&Path, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            visit_files(root, &path, visit)?;
            continue;
        }
        let relative = path.strip_prefix(root).unwrap();
        if kind.is_file() && pdx_localization::is_localization(relative) {
            visit(relative, &fs::read(&path)?)?;
            continue;
        }
        if !kind.is_file()
            || relative.starts_with("localisation")
            || !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
        {
            continue;
        }
        let bytes = fs::read(&path)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", relative.display())))?;
        visit(relative, &bytes)?;
    }
    Ok(())
}

fn physical_line(bytes: &[u8], offset: usize) -> usize {
    1 + (0..offset)
        .filter(|&i| bytes[i] == b'\n' || (bytes[i] == b'\r' && bytes.get(i + 1) != Some(&b'\n')))
        .count()
}

fn check_localization(relative: &Path, bytes: &[u8], scan: &mut Scan) {
    scan.localization_files += 1;
    let mut record = |code: &str, offset: usize| {
        scan.keys.push(Key {
            path: relative.to_string_lossy().replace('\\', "/"),
            line: physical_line(bytes, offset),
            code: code.into(),
            arguments: vec![],
        })
    };
    let source = match str::from_utf8(bytes) {
        Ok(source) => source,
        Err(error) => return record("invalid-utf8", error.valid_up_to()),
    };
    let result = pdx_localization::read(relative, source);
    scan.files
        .push(File::new(&scan.db, relative.into(), source.into()));
    for entry in result.entries {
        scan.languages
            .entry(entry.key.language.to_owned())
            .or_default()
            .insert(entry.key.name.to_owned());
    }
}

fn check_script(relative: &Path, bytes: &[u8], scan: &mut Scan) -> io::Result<()> {
    let path = relative.to_string_lossy().replace('\\', "/");
    let record = |code: &str, offset: usize, arguments| Key {
        path: path.clone(),
        line: 1 + bytes[..offset].iter().filter(|&&b| b == b'\n').count(),
        code: code.into(),
        arguments,
    };
    let source = match str::from_utf8(bytes) {
        Ok(source) => source,
        Err(error) => {
            scan.keys
                .push(record("invalid-utf8", error.valid_up_to(), vec![]));
            return Ok(());
        }
    };

    let start = Instant::now();
    let file = File::new(&scan.db, relative.into(), source.into());
    scan.files.push(file);
    let tree = parse(&scan.db, file);
    scan.parse_time += start.elapsed();

    let text = tree.syntax().text().to_string();
    if text.as_bytes() != bytes {
        let offset = bytes
            .iter()
            .zip(text.as_bytes())
            .take_while(|(a, b)| a == b)
            .count();
        scan.keys
            .push(record("round-trip-mismatch", offset, vec![]));
    }

    if let Ok(old) = pdxscript_old::script::parse(source, &path) {
        // The two revisions have distinct Rust types but share the full Document wire format.
        let matches = match tree.to_document(&path) {
            Ok(new) => serde_json::to_vec(&old)? == serde_json::to_vec(&new)?,
            Err(_) => false,
        };
        if !matches {
            scan.keys.push(record("document-mismatch", 0, vec![]));
        }
    }

    Ok(())
}

fn report_subtypes(result: &pdx_analysis::Definitions) {
    let rules = pdx_rules::bundled();
    for kind in ["event", "technology"] {
        let items = || {
            result
                .index
                .get(kind)
                .into_iter()
                .flat_map(|ids| ids.values().flatten())
        };
        for name in rules.kinds[kind].subtypes.keys() {
            let count = items().filter(|item| item.subtypes.contains(name)).count();
            println!("Subtype {kind}.{name} {count}");
        }
        if kind == "event" {
            let count = items()
                .filter(|item| {
                    item.subtypes.contains("triggered") && item.subtypes.contains("hidden")
                })
                .count();
            println!("Subtype event.triggered&hidden {count}");
        }
    }
}

fn report_inline(stats: &pdx_analysis::InlineStats) {
    println!(
        "Inline calls expanded {} ({} distinct sites) | not expanded {} (external script {}, missing script {}, missing parameter {}, invalid call {}, depth limit {}, work limit {}) | definitions from calls {}",
        stats.expanded,
        stats.distinct_sites,
        stats.external_script
            + stats.missing_script
            + stats.missing_parameter
            + stats.invalid_call
            + stats.depth_limit
            + stats.work_limit,
        stats.external_script,
        stats.missing_script,
        stats.missing_parameter,
        stats.invalid_call,
        stats.depth_limit,
        stats.work_limit,
        stats.definitions
    );
}

fn inference_line(kind: &str, counts: ScriptInferenceCoverage) -> String {
    let total = counts.narrowed + counts.unrestricted + counts.unknown;
    let share = |count: usize| {
        let percent = 100.0 * count as f64 / total.max(1) as f64;
        format!("{count}/{total} ({percent:.1}%)")
    };
    format!(
        "Script inference {kind} THIS | narrowed {} | unrestricted {} | unknown {}",
        share(counts.narrowed),
        share(counts.unrestricted),
        share(counts.unknown)
    )
}

fn verification_line(kind: &str, counts: ScriptVerificationCoverage) -> String {
    let ScriptVerificationCoverage {
        called,
        definitions,
        contradictions,
    } = counts;
    let percent = 100.0 * called as f64 / definitions.max(1) as f64;
    format!(
        "Script verification {kind} | called from known THIS {called}/{definitions} ({percent:.1}%) | contradicting calls {contradictions}"
    )
}

fn analyze(scan: &mut Scan, project: Project) {
    println!(
        "Events with known FROM | {}",
        pdx_analysis::known_event_from_count(&scan.db, project)
    );
    let targets = pdx_analysis::event_target_coverage(&scan.db, project);
    println!(
        "Event target reads | known {} | uncertain {} | no reaching save {}",
        targets.known, targets.uncertain, targets.missing
    );
    let coverage = pdx_analysis::script_inference_coverage(&scan.db, project);
    let verification = pdx_analysis::script_verification_coverage(&scan.db, project);
    for kind in ["scripted_trigger", "scripted_effect"] {
        println!(
            "{}",
            inference_line(kind, coverage.get(kind).copied().unwrap_or_default())
        );
    }
    for kind in ["scripted_trigger", "scripted_effect"] {
        println!(
            "{}",
            verification_line(kind, verification.get(kind).copied().unwrap_or_default())
        );
    }
    if scan.files.is_empty() {
        report_inline(&Default::default());
        report_subtypes(&Default::default());
        println!("Files matched 0 | unmatched 0");
        return;
    }
    let db = &scan.db;
    let sources: BTreeMap<_, _> = scan
        .files
        .iter()
        .map(|file| (file.path(db), file.text(db)))
        .collect();
    for diagnostic in diagnostics(db, project) {
        let location = &diagnostic.location;
        let bytes = sources[&location.path].as_bytes();
        let arguments = diagnostic
            .arguments
            .iter()
            .cloned()
            .map(|arg| match arg {
                Argument::ExpectedForm(form) => Symbol::ExpectedForm(form),
                Argument::ExpectedKind(s) => Symbol::ExpectedKind(s),
                Argument::ActualKind(s) => Symbol::ActualKind(s),
                Argument::SuggestedId(s) => Symbol::SuggestedId(s),
                Argument::Id(id) => Symbol::Id(id),
                Argument::FieldName(name) => Symbol::FieldName(name),
                Argument::ScopeType(scope) => Symbol::ScopeType(scope),
                Argument::ScopeSlot(slot) => Symbol::ScopeSlot(slot),
                Argument::Library(source) => Symbol::Library(source),
                Argument::SuggestedKind(kind) => Symbol::SuggestedKind(kind),
            })
            .collect();
        scan.keys.push(Key {
            path: location.path.to_string_lossy().replace('\\', "/"),
            line: physical_line(bytes, location.range.start),
            code: diagnostic.code.as_str().into(),
            arguments,
        });
    }
    let result = definitions(db, project);
    for (name, members) in &result.enum_members {
        println!("Complex enum {name} | {}", members.len());
    }
    report_inline(&result.inline);
    report_subtypes(result);
    println!(
        "Files matched {} | unmatched {}",
        result.matched_files,
        scan.files
            .iter()
            .filter(|f| !pdx_localization::is_localization(f.path(db)))
            .count()
            - result.matched_files
    );
    for (kind, ids) in &result.index {
        println!(
            "Definitions {kind} {}",
            ids.values().map(Vec::len).sum::<usize>()
        );
    }
}

fn read_localization(input: &Input, scan: &mut Scan) -> io::Result<()> {
    let start = Instant::now();
    let localization = input.root.join("localisation");
    if localization.try_exists()? {
        visit_files(&input.root, &localization, &mut |path, bytes| {
            check_localization(path, bytes, scan);
            Ok(())
        })?;
    }
    report_localization(input, scan, start.elapsed());
    scan.sort_files();
    scan.languages.clear();
    Ok(())
}

fn report_localization(input: &Input, scan: &Scan, elapsed: Duration) {
    println!(
        "Time reading localization {} | {} files | {:.3}s",
        input.id,
        scan.localization_files,
        elapsed.as_secs_f64()
    );
    for (language, keys) in &scan.languages {
        println!("Localization {language} {} keys", keys.len());
    }
}

pub(super) fn load_project(input: &Input) -> io::Result<Scan> {
    let mut scan = Scan::default();
    scripts(input, |path, bytes| {
        if let Ok(text) = str::from_utf8(bytes) {
            scan.files
                .push(File::new(&scan.db, path.into(), text.into()));
        }
        Ok(())
    })?;
    read_localization(input, &mut scan)?;
    Ok(scan)
}

impl Scan {
    fn sort_files(&mut self) {
        self.files
            .sort_by(|a, b| a.path(&self.db).cmp(b.path(&self.db)));
    }
}

pub(super) fn scan_baseline(input: &Input) -> io::Result<Scan> {
    let mut scan = Scan::default();
    scripts(input, |path, bytes| check_script(path, bytes, &mut scan))?;
    println!(
        "Time parsing {} | {} files | {:.3}s",
        input.id,
        scan.files.len(),
        scan.parse_time.as_secs_f64()
    );

    read_localization(input, &mut scan)?;
    Ok(scan)
}

pub fn check(
    input: &Input,
    dir: &Path,
    providers: Vec<String>,
    write: bool,
    scan: &mut Scan,
    project: Project,
) -> io::Result<bool> {
    let file = dir.join(format!("{}.json", input.id));
    let baseline: Baseline = match fs::read(&file) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if write && e.kind() == io::ErrorKind::NotFound => Baseline {
            identity: input.identity.clone(),
            providers: vec![],
            rows: vec![],
        },
        Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", file.display()))),
    };
    if !write && (baseline.identity != input.identity || baseline.providers != providers) {
        eprintln!("{}: inputs changed", input.id);
        return Ok(false);
    }
    let start = Instant::now();
    analyze(scan, project);
    if project.vanilla(&scan.db).is_some() {
        println!(
            "Calls using vanilla name templates | {}",
            pdx_analysis::vanilla_template_calls(&scan.db, project)
        );
        println!(
            "Event target reads resolved only by vanilla | {}",
            pdx_analysis::vanilla_target_uses(&scan.db, project)
        );
        println!(
            "Scripted variable uses resolved only by vanilla | {}",
            pdx_analysis::vanilla_scripted_variable_uses(&scan.db, project)
        );
    }
    println!(
        "Time checking {} | {:.3}s",
        input.id,
        start.elapsed().as_secs_f64()
    );
    let mut keys = std::mem::take(&mut scan.keys);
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
            Some((Some(Defect::Tool | Defect::Unresolved), link))
                if !link.as_deref().is_some_and(is_linear_issue) =>
            {
                Some("missing Linear issue")
            }
            Some((Some(Defect::OtherMod), link))
                if !link
                    .as_deref()
                    .is_some_and(|s| is_workshop_page(s) || is_linear_issue(s)) =>
            {
                Some("missing Workshop page or Linear issue")
            }
            Some((Some(Defect::Rule), link))
                if !link.as_deref().is_some_and(|s| {
                    s.starts_with("https://github.com/") && s.contains("/pull/")
                }) =>
            {
                Some("missing config pull request")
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
    let (mut inputs, mut rules, mut tools, mut other_mods, mut unresolved, mut unclassified) =
        (0, 0, 0, 0, 0, 0);
    for row in &rows {
        match row.class {
            Some(Defect::Input) => inputs += 1,
            Some(Defect::Rule) => rules += 1,
            Some(Defect::Tool) => tools += 1,
            Some(Defect::OtherMod) => other_mods += 1,
            Some(Defect::Unresolved) => unresolved += 1,
            None => unclassified += 1,
        }
    }
    println!(
        "Rows {} | input-defect {inputs} | rule-defect {rules} | tool-defect {tools} | other-mod {other_mods} | unresolved {unresolved} | unclassified {unclassified}",
        input.id
    );
    if write {
        let updated = Baseline {
            identity: input.identity.clone(),
            providers,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_uses_all_three_outcomes_as_the_denominator() {
        assert_eq!(
            inference_line(
                "scripted_trigger",
                ScriptInferenceCoverage {
                    narrowed: 3,
                    unrestricted: 2,
                    unknown: 1
                }
            ),
            "Script inference scripted_trigger THIS | narrowed 3/6 (50.0%) | unrestricted 2/6 (33.3%) | unknown 1/6 (16.7%)"
        );
    }

    #[test]
    fn localization_rows_count_each_physical_line_once() {
        let mut scan = Scan::default();
        check_localization(
            Path::new("localisation/l_english.yml"),
            "﻿l_english:\rbroken\r\nmore\nlast".as_bytes(),
            &mut scan,
        );
        let project = Project::new(
            &scan.db,
            "src/mod.pdx".into(),
            scan.files.clone(),
            pdx_rules::bundled(),
        );
        analyze(&mut scan, project);
        assert_eq!(
            scan.keys.iter().map(|k| k.line).collect::<Vec<_>>(),
            [2, 3, 4]
        );
    }

    fn scan(bytes: &[u8]) -> Scan {
        let mut scan = Scan::default();
        check_script(Path::new("events/test.txt"), bytes, &mut scan).unwrap();
        let project = Project::new(
            &scan.db,
            "src/mod.pdx".into(),
            scan.files.clone(),
            pdx_rules::bundled(),
        );
        analyze(&mut scan, project);
        scan
    }

    #[test]
    fn invalid_utf8_is_a_row_at_the_first_bad_byte() {
        let result = scan(b"a = 1\r\n# \xff");
        assert_eq!(result.files.len(), 0);
        assert_eq!(result.keys.len(), 1);
        let key = &result.keys[0];
        assert_eq!(key.code, "invalid-utf8");
        assert_eq!(key.path, "events/test.txt");
        assert_eq!(key.line, 2);
    }

    #[test]
    fn preserves_trivia_and_reports_recovery_after_an_error() {
        let result = scan("\u{feff}cost = 2 # é\r\n".as_bytes());
        assert_eq!(result.files.len(), 1);
        assert!(result.keys.is_empty());

        let result = scan(b"cost =\ntier = 2\n}");
        let codes: Vec<_> = result.keys.iter().map(|key| key.code.as_str()).collect();
        assert_eq!(codes, ["missing-value", "stray-closing-brace"]);
    }

    #[test]
    fn changed_recovery_of_an_accepted_document_is_a_mismatch() {
        let result = scan(b"a = {\nb = {}");
        let codes: Vec<_> = result.keys.iter().map(|key| key.code.as_str()).collect();
        assert_eq!(codes, ["document-mismatch", "missing-closing-brace"]);
    }
}
