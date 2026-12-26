use super::{ExpansionFrame, Origin, plain, variables};
use crate::{Code, Diagnostic, File, Location, Project, Severity};
use pdxscript::script::{
    Mode, parse_syntax,
    syntax::{Entry, Root, Value},
};
use salsa::Database;
use std::{collections::BTreeMap, ops::Range, path::Path};

// Valid scripts recurse once or more per generated item. Stellaris 4.6.1 loads
// Gigastructural Engineering, which nests more than 512 calls for its largest
// design. A debug build overflows a 2 MB thread stack at 1024.
const MAX_DEPTH: usize = 512;
// Bound branching recursion independently for each call in a project file.
const MAX_EXPANSIONS: usize = 4096;

struct Argument {
    text: String,
    source: Option<ArgumentSource>,
    // An unquoted @[ ] argument, or @\[ ] in a script template. The game inserts
    // its result, not its text.
    math: bool,
    // An unquoted @name argument. The game inserts its value, which is not
    // known during expansion.
    variable: bool,
}

impl Argument {
    /// The replacement for a parameter, or None if the result is unknown and
    /// the parameter supplies only part of a longer word.
    fn value(
        &self,
        inside_math: bool,
        whole_word: bool,
    ) -> Option<(String, Option<ArgumentSource>)> {
        if self.math {
            if let Some(number) = variables::constant_math(&self.text) {
                return Some((number, None));
            }
            if inside_math {
                // Variables resolve later, in the expanded file. Parentheses
                // keep the order of evaluation. "(" replaces "[".
                let bracket = self.text.find('[')?;
                let body = &self.text[bracket + 1..self.text.len() - 1];
                let source = self.source.clone().map(|mut source| {
                    source.location.range.start += bracket;
                    source
                });
                return Some((format!("({body})"), source));
            }
            if !whole_word {
                return None;
            }
        }
        if self.variable && !inside_math && !whole_word {
            return None;
        }
        Some((self.text.clone(), self.source.clone()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ArgumentSource {
    location: Location,
    // Byte positions in the unescaped text where a backslash was removed.
    escapes: Vec<usize>,
}

impl ArgumentSource {
    fn location(&self, span: Range<usize>) -> Location {
        let offset =
            |at| self.location.range.start + at + self.escapes.partition_point(|&q| q < at);
        Location {
            path: self.location.path.clone(),
            range: offset(span.start)..offset(span.end),
        }
    }
}

type Arguments = BTreeMap<String, Argument>;

#[derive(Debug, Default, PartialEq, Eq)]
/// Counts call executions, including repeated calls inside templates.
pub struct InlineStats {
    pub expanded: usize,
    /// Original call sites expanded at least once.
    pub distinct_sites: usize,
    /// Calls known only by library path, with no body to expand.
    pub external_script: usize,
    pub missing_script: usize,
    pub missing_parameter: usize,
    pub invalid_call: usize,
    pub depth_limit: usize,
    pub work_limit: usize,
    /// Indexed definitions originating in an expanded script.
    pub definitions: usize,
}

impl InlineStats {
    pub(super) fn add_calls(&mut self, file: &Self) {
        // Distinct sites and definitions are counted on the combined index.
        let Self {
            expanded,
            external_script,
            missing_script,
            missing_parameter,
            invalid_call,
            depth_limit,
            work_limit,
            distinct_sites: _,
            definitions: _,
        } = file;
        self.expanded += expanded;
        self.external_script += external_script;
        self.missing_script += missing_script;
        self.missing_parameter += missing_parameter;
        self.invalid_call += invalid_call;
        self.depth_limit += depth_limit;
        self.work_limit += work_limit;
    }
}

pub(crate) fn script_name(path: &Path) -> Option<String> {
    let relative = path.strip_prefix("common/inline_scripts").ok()?;
    Some(
        relative
            .with_extension("")
            .to_string_lossy()
            .replace('\\', "/"),
    )
}

#[salsa::tracked(returns(ref))]
pub(crate) fn scripts(db: &dyn Database, project: Project) -> BTreeMap<String, File> {
    project
        .files(db)
        .iter()
        .filter_map(|&file| Some((script_name(file.path(db))?, file)))
        .collect()
}

// Each edit replaces a range of the original text with either an argument
// or a complete script with its own source map.
#[derive(Debug, PartialEq, Eq)]
struct Edit {
    output: Range<usize>,
    input: Range<usize>,
    replacement: Option<Replacement>,
}

#[derive(Debug, PartialEq, Eq)]
enum Replacement {
    Script(Box<SourceMap>),
    Argument(ArgumentSource),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct SourceMap {
    path: std::path::PathBuf,
    edits: Vec<Edit>,
    template: Option<Box<SourceMap>>,
}

impl SourceMap {
    fn offset(&self, pos: usize, end: bool) -> usize {
        let n = self
            .edits
            .partition_point(|e| e.output.start < pos || (!end && e.output.start == pos));
        if n == 0 {
            return pos;
        }
        let edit = &self.edits[n - 1];
        if pos < edit.output.end {
            return if end {
                edit.input.end
            } else {
                edit.input.start
            };
        }
        edit.input.end + (pos - edit.output.end)
    }

    fn original(&self, span: Range<usize>) -> Location {
        let start = self.offset(span.start, false);
        let end = self.offset(span.end, true).max(start);
        if let Some(template) = &self.template {
            return template.original(start..end);
        }
        Location {
            path: self.path.clone(),
            range: start..end,
        }
    }

    fn containing(&self, span: &Range<usize>) -> Option<(&Replacement, Range<usize>)> {
        let n = self.edits.partition_point(|e| e.output.start <= span.start);
        let edit = self.edits.get(n.checked_sub(1)?)?;
        if !edit.output.contains(&span.start) || span.end > edit.output.end {
            return None;
        }
        Some((
            edit.replacement.as_ref()?,
            span.start - edit.output.start..span.end - edit.output.start,
        ))
    }

    // Keep the call and template locations for grouping. A name supplied by a
    // parameter can additionally point to the exact bytes in the argument.
    pub(super) fn argument(&self, span: Range<usize>) -> Option<Location> {
        if let Some((replacement, range)) = self.containing(&span) {
            return match replacement {
                Replacement::Script(script) => script.argument(range),
                Replacement::Argument(arg) => Some(arg.location(range)),
            };
        }
        let template = self.template.as_ref()?;
        template.argument(self.offset(span.start, false)..self.offset(span.end, true))
    }

    pub(super) fn origin(&self, span: Range<usize>) -> Origin {
        if let Some((Replacement::Script(script), range)) = self.containing(&span) {
            let mut origin = script.origin(range);
            origin
                .expansion
                .insert(0, ExpansionFrame::Call(self.original(span)));
            return origin;
        }
        Origin {
            source: self.original(span),
            expansion: vec![],
        }
    }
}

#[derive(Default)]
pub(super) struct Expanded {
    pub text: String,
    pub map: SourceMap,
}

impl Expanded {
    fn replace(
        &mut self,
        source: &str,
        input: Range<usize>,
        text: &str,
        replacement: Option<Replacement>,
    ) {
        let cursor = self.map.edits.last().map_or(0, |edit| edit.input.end);
        self.text.push_str(&source[cursor..input.start]);
        let start = self.text.len();
        self.text.push_str(text);
        self.map.edits.push(Edit {
            output: start..self.text.len(),
            input,
            replacement,
        });
    }

    fn finish(&mut self, source: &str) {
        let cursor = self.map.edits.last().map_or(0, |edit| edit.input.end);
        self.text.push_str(&source[cursor..]);
    }
}

fn in_word(c: char) -> bool {
    !(c.is_whitespace() || matches!(c, '=' | '{' | '}' | '<' | '>' | '!' | '"' | '[' | ']'))
}

fn ends_inside_math(text: &str) -> bool {
    let start = text.rfind("@[").max(text.rfind(r"@\["));
    start.is_some_and(|start| !text[start..].contains(']'))
}

// Operate on text: an argument can supply an operator or several entries.
fn substitute(path: &Path, source: &str, args: &Arguments) -> Expanded {
    let mut result = Expanded::default();
    result.map.path = path.into();
    let mut cursor = 0;
    if source.starts_with('\u{feff}') {
        cursor = 3;
        result.replace(source, 0..cursor, "", None);
    }
    let mut regions = Vec::new();
    let mut active = true;
    let mut quoted = false;
    let mut quote = 0;
    let mut math_depth = 0;
    while cursor < source.len() {
        let rest = &source[cursor..];
        if quoted && rest.starts_with(r#"\""#) {
            cursor += 2;
            continue;
        }
        if !quoted && (rest.starts_with("@[") || rest.starts_with(r"@\[")) {
            math_depth += 1;
            cursor += if rest.starts_with("@[") { 2 } else { 3 };
            continue;
        }
        if !quoted && math_depth > 0 && rest.starts_with(']') {
            math_depth -= 1;
            cursor += 1;
            continue;
        }
        if !quoted && rest.starts_with('#') {
            cursor += rest.find('\n').unwrap_or(rest.len());
            continue;
        }
        if !quoted
            && rest.starts_with("[[")
            && let Some(end) = rest.find(']')
        {
            let name = rest[2..end].trim();
            regions.push((cursor, active));
            let selected = match name.strip_prefix('!') {
                Some(name) => !args.contains_key(name),
                None => args.contains_key(name),
            };
            active &= selected;
            if active {
                result.replace(source, cursor..cursor + end + 1, "", None);
            }
            cursor += end + 1;
            continue;
        }
        if !quoted
            && rest.starts_with(']')
            && let Some((start, parent)) = regions.pop()
        {
            if parent {
                result.replace(
                    source,
                    (if active { cursor } else { start })..cursor + 1,
                    "",
                    None,
                );
            }
            active = parent;
        }
        if active
            && let Some(after) = rest.strip_prefix('$')
            && let Some(end) = after.find('$')
            && let Some(value) = args.get(&after[..end])
        {
            let input = cursor..cursor + end + 2;
            let whole_word = !source[..input.start].ends_with(in_word)
                && !source[input.end..].starts_with(in_word);
            let inside_math =
                math_depth > 0 || (quoted && ends_inside_math(&source[quote..cursor]));
            let Some((text, origin)) = value.value(inside_math, whole_word) else {
                cursor += end + 2;
                continue;
            };
            if quoted && text.contains('"') {
                let text = text.replace('"', r#"\""#);
                let original = origin
                    .as_ref()
                    .filter(|arg| arg.location.range.len() == text.len())
                    .map(|arg| {
                        Replacement::Argument(ArgumentSource {
                            location: arg.location.clone(),
                            escapes: vec![],
                        })
                    });
                result.replace(source, input, &text, original);
            } else {
                result.replace(source, input, &text, origin.map(Replacement::Argument));
            }
            cursor += end + 2;
            continue;
        }
        if rest.starts_with('"') {
            quoted = !quoted;
            quote = cursor;
        }
        cursor += rest.chars().next().unwrap().len_utf8();
    }
    result.finish(source);
    result
}

/// Whether the game reads a file's definitions again at each use. Only there it
/// turns `@\[` into `@[` before it calls an inline script (Stellaris 4.6.2). An
/// inline script that such a file calls keeps the backslash.
fn is_script_template(path: &Path) -> bool {
    [
        "common/scripted_effects",
        "common/scripted_triggers",
        "common/script_values",
    ]
    .iter()
    .any(|folder| path.starts_with(folder))
}

fn argument(value: Value, map: &SourceMap) -> Argument {
    let mut range: Range<usize> = value.syntax().text_range().into();
    let raw = value.syntax().to_string();
    let math = (raw.starts_with("@[")
        || (raw.starts_with(r"@\[") && is_script_template(&map.path)))
        && raw.ends_with(']');
    let variable = raw.starts_with('@') && !raw.contains('[');
    let mut escapes = Vec::new();
    let text = match raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        Some(inner) => {
            range.start += 1;
            range.end -= 1;
            for (i, _) in inner.match_indices(r#"\""#) {
                escapes.push(i - escapes.len());
            }
            inner.replace(r#"\""#, "\"")
        }
        None => raw,
    };
    // Only a literal or one contiguous forwarded argument has a byte-for-byte source.
    let location = if let Some(location) = map.argument(range.clone()) {
        (location.range.len() == range.len()).then_some(location)
    } else {
        let i = map
            .edits
            .partition_point(|edit| edit.output.end <= range.start);
        let literal = map
            .edits
            .get(i)
            .is_none_or(|edit| edit.output.start >= range.end);
        literal.then(|| map.original(range))
    };
    let source = location.map(|location| ArgumentSource { location, escapes });
    Argument {
        text,
        source,
        math,
        variable,
    }
}

fn arguments(entry: &Entry, map: &SourceMap) -> Option<(String, Arguments)> {
    if entry.operator()?.syntax().text() != "=" {
        return None;
    }
    let mut args = Arguments::new();
    let path = match entry.value()? {
        Value::Scalar(s) => plain::text(s.syntax()),
        Value::Block(block) => {
            for arg in block.entries() {
                if arg.operator()?.syntax().text() != "=" {
                    return None;
                }
                let name = plain::text(arg.key()?.syntax());
                let value = arg.value()?;
                if name == "script"
                    && (args.contains_key(&name) || !matches!(value, Value::Scalar(_)))
                {
                    return None;
                }
                args.insert(name, argument(value, map));
            }
            args.remove("script")?.text
        }
        _ => return None,
    };
    Some((path.replace('\\', "/"), args))
}

pub(super) struct Expander<'a> {
    pub db: &'a dyn Database,
    pub project: Project,
    pub sites: std::collections::HashSet<Location>,
    pub stats: InlineStats,
    pub diagnostics: Vec<Diagnostic>,
}

impl Expander<'_> {
    pub fn file(&mut self, source: &str, path: &Path, root: Root) -> Option<Expanded> {
        if !source.contains("inline_script") {
            return None;
        }
        let expanded = self.expand(source, root, SourceMap::file(path), &mut vec![], &mut 0);
        (!expanded.map.edits.is_empty()).then_some(expanded)
    }

    fn expand(
        &mut self,
        source: &str,
        root: Root,
        map: SourceMap,
        calls: &mut Vec<Location>,
        remaining: &mut usize,
    ) -> Expanded {
        let mut result = Expanded::default();
        result.map.template = Some(Box::new(map));
        let mut cursor = 0;
        for entry in root.syntax().descendants().filter_map(Entry::cast) {
            let span: Range<usize> = entry.syntax().text_range().into();
            if span.start < cursor
                || !entry
                    .key()
                    .is_some_and(|key| key.syntax().text() == "inline_script")
            {
                continue;
            }
            cursor = span.end;
            let Some((path, args)) = arguments(&entry, result.map.template.as_ref().unwrap())
            else {
                self.stats.invalid_call += 1;
                continue;
            };
            if path.contains('$') {
                self.stats.missing_parameter += 1;
                continue;
            }
            let Some(&file) = scripts(self.db, self.project).get(&path) else {
                if self
                    .project
                    .libraries(self.db)
                    .any(|facts| facts.inline_scripts.contains(&path))
                {
                    self.stats.external_script += 1;
                } else {
                    self.stats.missing_script += 1;
                }
                continue;
            };
            let site = result.map.template.as_ref().unwrap().original(span.clone());
            if calls.is_empty() {
                *remaining = MAX_EXPANSIONS;
            }
            if calls.len() >= MAX_DEPTH || *remaining == 0 {
                if *remaining == 0 {
                    self.stats.work_limit += 1;
                } else {
                    self.stats.depth_limit += 1;
                }
                self.diagnostics.push(Diagnostic {
                    code: Code::NestingLimit,
                    severity: Severity::Error,
                    location: site,
                    arguments: vec![],
                    scope_source: None,
                    related: vec![calls[0].clone()],
                });
                continue;
            }
            *remaining -= 1;
            self.stats.expanded += 1;
            self.sites.insert(site.clone());
            calls.push(site);
            let script = substitute(file.path(self.db), file.text(self.db), &args);
            let tree = parse_syntax(&script.text, Mode::Plain);
            let nested = self.expand(&script.text, tree.root(), script.map, calls, remaining);
            calls.pop();
            // Keep a trailing comment from swallowing the caller's next entry.
            result.replace(
                source,
                span,
                &format!("{}\n", nested.text),
                Some(Replacement::Script(Box::new(nested.map))),
            );
        }
        result.finish(source);
        result
    }
}

impl SourceMap {
    pub fn file(path: &Path) -> Self {
        Self {
            path: path.into(),
            ..Default::default()
        }
    }
}

pub(super) fn locate(diagnostic: &mut Diagnostic, origin: Origin) {
    diagnostic.location = origin.source;
    if let Some(ExpansionFrame::Call(call)) = origin.expansion.first() {
        diagnostic.related.insert(0, call.clone());
    }
}

// Keep script locations primary while collecting occurrences. Only a
// single occurrence moves to the caller, with the script as context.
pub(crate) fn group(diagnostics: Vec<Diagnostic>) -> Vec<Diagnostic> {
    use std::collections::hash_map::Entry;
    let mut groups = std::collections::HashMap::new();
    let mut result: Vec<Diagnostic> = Vec::new();
    for diagnostic in diagnostics {
        if script_name(&diagnostic.location.path).is_some() && !diagnostic.related.is_empty() {
            let key = (
                diagnostic.location.clone(),
                diagnostic.code,
                diagnostic.severity,
                diagnostic.arguments.clone(),
                diagnostic.scope_source.clone(),
            );
            match groups.entry(key) {
                Entry::Vacant(slot) => {
                    slot.insert((result.len(), false));
                }
                Entry::Occupied(mut slot) => {
                    let (index, repeated) = slot.get_mut();
                    *repeated = true;
                    result[*index].related.extend(diagnostic.related);
                    continue;
                }
            }
        }
        result.push(diagnostic);
    }
    for (index, repeated) in groups.into_values() {
        if !repeated {
            let diagnostic = &mut result[index];
            std::mem::swap(&mut diagnostic.location, &mut diagnostic.related[0]);
        }
    }
    result
}
