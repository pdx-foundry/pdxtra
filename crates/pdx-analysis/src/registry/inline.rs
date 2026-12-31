use super::{ExpansionFrame, Origin, plain, variables};
use crate::{Code, Diagnostic, File, Location, Project, Severity};
use pdx_rules::Rules;
use pdxscript::script::{
    Mode, parse_syntax,
    syntax::{Entry, Kind, Root, Value},
};
use rowan::WalkEvent;
use salsa::Database;
use std::{borrow::Cow, collections::BTreeMap, ops::Range, path::Path, sync::Arc};

// Gigastructural Engineering nests over 768 calls to fill its ship slots.
pub(super) const MAX_DEPTH: usize = 896;
// Retain the previous cutoff for recovery when the expanded syntax is too deep.
pub(super) const RECOVERY_DEPTH: usize = 512;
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
pub(super) struct ArgumentSource {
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

// Scripted calls and inline scripts both insert the contents of a quoted
// argument. Keep byte positions in the decoded text for mapping spans back.
fn unquote(mut inner: &str) -> (String, Vec<usize>) {
    let mut text = String::with_capacity(inner.len());
    let mut escapes = Vec::new();
    while let Some((before, after)) = inner.split_once('\\') {
        text.push_str(before);
        if after.starts_with(['\\', '"']) {
            escapes.push(text.len());
            text.push_str(&after[..1]);
            inner = &after[1..];
        } else {
            text.push('\\');
            inner = after;
        }
    }
    text.push_str(inner);
    (text, escapes)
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

#[derive(Debug, PartialEq, Eq)]
struct Edit<T> {
    output: Range<usize>,
    input: Range<usize>,
    replacement: T,
}

fn cursor<T>(edits: &[Edit<T>]) -> usize {
    edits.last().map_or(0, |edit| edit.input.end)
}

fn input_span<T>(edits: &[Edit<T>], span: Range<usize>) -> Range<usize> {
    enum Boundary {
        Start,
        End,
    }
    let offset = |pos: usize, boundary: Boundary| {
        let n = edits.partition_point(|e| match boundary {
            Boundary::Start => e.output.start <= pos,
            Boundary::End => e.output.start < pos,
        });
        if n == 0 {
            return pos;
        }
        let edit = &edits[n - 1];
        if pos < edit.output.end {
            return match boundary {
                Boundary::Start => edit.input.start,
                Boundary::End => edit.input.end,
            };
        }
        edit.input.end + (pos - edit.output.end)
    };
    let start = offset(span.start, Boundary::Start);
    start..offset(span.end, Boundary::End).max(start)
}

fn containing<'a, T>(edits: &'a [Edit<T>], span: &Range<usize>) -> Option<(&'a T, Range<usize>)> {
    let n = edits.partition_point(|e| e.output.start <= span.start);
    let edit = edits.get(n.checked_sub(1)?)?;
    if !edit.output.contains(&span.start) || span.end > edit.output.end {
        return None;
    }
    Some((
        &edit.replacement,
        span.start - edit.output.start..span.end - edit.output.start,
    ))
}

#[derive(Debug, PartialEq, Eq)]
enum TemplateSource {
    Local(std::path::PathBuf),
    // External bodies have no author-visible path. Anchor literals at the call.
    External { name: String, call: Location },
}

#[derive(Debug, PartialEq, Eq)]
struct TemplateMap {
    source: TemplateSource,
    edits: Box<[Edit<Option<ArgumentSource>>]>,
    deferred: Box<[usize]>,
}

impl TemplateMap {
    fn original(&self, span: Range<usize>) -> Location {
        match &self.source {
            TemplateSource::Local(path) => Location {
                path: path.clone(),
                range: input_span(&self.edits, span),
            },
            TemplateSource::External { call, .. } => call.clone(),
        }
    }

    fn argument(&self, span: Range<usize>) -> Option<Location> {
        let (source, range) = containing(&self.edits, &span)?;
        Some(source.as_ref()?.location(range))
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ScriptMap {
    template: TemplateMap,
    calls: Box<[Edit<usize>]>,
}

// Calls index completed scripts so lookup, comparison and drop all use
// constant stack space, even for a long chain of calls.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct InlineMap {
    root: ScriptMap,
    scripts: Box<[ScriptMap]>,
}

impl InlineMap {
    fn trace(
        &self,
        mut span: Range<usize>,
        mut visit: impl FnMut(&TemplateMap, Range<usize>),
    ) -> (&TemplateMap, Range<usize>) {
        let mut script = &self.root;
        loop {
            let input = input_span(&script.calls, span.clone());
            let Some((&child, range)) = containing(&script.calls, &span) else {
                return (&script.template, input);
            };
            visit(&script.template, input);
            script = &self.scripts[child];
            span = range;
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum SourceMap {
    Inline(InlineMap),
    Quoted {
        source: ArgumentSource,
        parent: Option<Arc<SourceMap>>,
    },
}

impl SourceMap {
    // Validation needs the template identity even when diagnostics point at the call.
    pub(super) fn external_script(&self, mut span: Range<usize>) -> Option<&str> {
        let mut current = self;
        loop {
            match current {
                Self::Inline(map) => {
                    let (template, _) = map.trace(span, |_, _| {});
                    return match &template.source {
                        TemplateSource::Local(_) => None,
                        TemplateSource::External { name, .. } => Some(name),
                    };
                }
                Self::Quoted { source, parent } => {
                    span = source.location(span).range;
                    current = parent.as_deref()?;
                }
            }
        }
    }

    // Count substitutions in the final script. A forwarded argument inside
    // another inline call is consumed there, not an additional use.
    pub(super) fn argument_uses(&self) -> impl Iterator<Item = &Location> {
        let scripts = match self {
            Self::Inline(map) => map.scripts.as_ref(),
            Self::Quoted { .. } => &[],
        };
        scripts.iter().flat_map(|script| {
            script.template.edits.iter().filter_map(|edit| {
                let source = edit.replacement.as_ref()?;
                if script
                    .calls
                    .iter()
                    .any(|call| call.input.contains(&edit.output.start))
                {
                    return None;
                }
                Some(&source.location)
            })
        })
    }

    /// Does any part of this expanded span come from an inline call?
    pub(super) fn overlaps_call(&self, span: Range<usize>) -> bool {
        let Self::Inline(map) = self else {
            return false;
        };
        let calls = &map.root.calls;
        let next = calls.partition_point(|call| call.output.end <= span.start);
        calls
            .get(next)
            .is_some_and(|call| call.output.start < span.end)
    }

    pub(super) fn original_span(&self, span: Range<usize>) -> Range<usize> {
        let Self::Inline(map) = self else {
            return span;
        };
        input_span(&map.root.calls, span)
    }

    // Byte position in the immediately enclosing script or expanded file.
    pub(super) fn argument_start(&self) -> Option<usize> {
        match self {
            Self::Quoted { source, .. } => Some(source.location.range.start),
            Self::Inline(_) => None,
        }
    }

    pub(super) fn quoted(
        raw: &str,
        path: &Path,
        start: usize,
        parent: Option<Arc<Self>>,
    ) -> (String, Self) {
        let (text, escapes) = unquote(&raw[1..raw.len() - 1]);
        let location = Location {
            path: path.into(),
            range: start + 1..start + raw.len() - 1,
        };
        let source = ArgumentSource { location, escapes };
        (text, Self::Quoted { source, parent })
    }

    // Keep the call and template locations for grouping. A name supplied by a
    // parameter can additionally point to the exact bytes in the argument.
    pub(super) fn argument(&self, span: Range<usize>) -> Option<Location> {
        let Self::Inline(map) = self else {
            return None;
        };
        let (template, range) = map.trace(span, |_, _| {});
        template.argument(range)
    }

    // A variable or math argument embedded in a word keeps the placeholder
    // spelling. The enclosing script does not declare that parameter.
    pub(super) fn deferred_argument(&self, span: Range<usize>) -> bool {
        let Self::Inline(map) = self else {
            return false;
        };
        let (template, range) = map.trace(span, |_, _| {});
        template.deferred.binary_search(&range.start).is_ok()
    }

    /// Map an expanded byte range to its source and outermost-first calls.
    pub(super) fn origin(&self, span: Range<usize>) -> Origin {
        self.map_origin(span, false)
    }

    pub(super) fn author_origin(&self, span: Range<usize>) -> Origin {
        self.map_origin(span, true)
    }

    fn map_origin(&self, mut span: Range<usize>, prefer_argument: bool) -> Origin {
        let mut expansion = Vec::new();
        // Decode a nested span through each enclosing quote before looking
        // up the inline call that supplied those bytes.
        let mut current = self;
        let map = loop {
            match current {
                Self::Inline(map) => break map,
                Self::Quoted { source, parent } => {
                    let source = source.location(span);
                    let Some(parent) = parent else {
                        return Origin { source, expansion };
                    };
                    span = source.range;
                    current = parent;
                }
            }
        };
        let (template, range) = map.trace(span, |caller, call| {
            if matches!(caller.source, TemplateSource::Local(_)) {
                expansion.push(ExpansionFrame::Call(caller.original(call)));
            }
        });
        if let TemplateSource::External { call, .. } = &template.source {
            // The local call is already the source of an external literal.
            if matches!(expansion.last(), Some(ExpansionFrame::Call(site)) if site == call) {
                expansion.pop();
            }
            return Origin {
                source: template.argument(range).unwrap_or_else(|| call.clone()),
                expansion,
            };
        }
        if (prefer_argument || matches!(self, Self::Quoted { .. }))
            && let Some(source) = template.argument(range.clone())
        {
            return Origin { source, expansion };
        }
        Origin {
            source: template.original(range),
            expansion,
        }
    }
}

pub(super) struct Expanded {
    pub text: String,
    pub map: SourceMap,
    pub max_depth: usize,
}

#[derive(Default)]
struct Substituted {
    text: String,
    edits: Vec<Edit<Option<ArgumentSource>>>,
    deferred: Vec<usize>,
}

impl Substituted {
    fn defer(&mut self, at: usize) {
        self.deferred
            .push(self.text.len() + at - cursor(&self.edits));
    }

    fn replace(
        &mut self,
        source: &str,
        input: Range<usize>,
        text: &str,
        replacement: Option<ArgumentSource>,
    ) {
        self.text
            .push_str(&source[cursor(&self.edits)..input.start]);
        let start = self.text.len();
        self.text.push_str(text);
        self.edits.push(Edit {
            output: start..self.text.len(),
            input,
            replacement,
        });
    }

    fn finish(&mut self, source: &str) {
        self.text.push_str(&source[cursor(&self.edits)..]);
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
fn substitute(source: &str, args: &Arguments) -> Substituted {
    let mut result = Substituted::default();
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
                result.defer(cursor);
                cursor += end + 2;
                continue;
            };
            if quoted && text.contains('"') {
                let text = text.replace('"', r#"\""#);
                let original = origin
                    .as_ref()
                    .filter(|arg| arg.location.range.len() == text.len())
                    .map(|arg| ArgumentSource {
                        location: arg.location.clone(),
                        escapes: vec![],
                    });
                result.replace(source, input, &text, original);
            } else {
                result.replace(source, input, &text, origin);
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

// Expansion precedes output planning. A module can mix several destinations,
// so use the enclosing declaration only for calls written in the module itself.
fn caller_is_template(source: &TemplateSource, value: &Value, rules: &Rules) -> bool {
    let TemplateSource::Local(path) = source else {
        return false;
    };
    if !crate::engine::is_augmented(path) {
        return is_script_template(path);
    }
    let Some(node) = value
        .syntax()
        .ancestors()
        .take_while(|n| n.kind() != Kind::Root)
        .last()
    else {
        return false;
    };
    let entry = Entry::cast(node.clone());
    let kind = if let Some(marker) = super::registry_marker(&node, entry.as_ref()) {
        rules.kinds.get(marker.text().split('.').next().unwrap())
    } else {
        entry
            .and_then(|e| e.key())
            .and_then(|key| super::native_kind(rules, &plain::text(key.syntax())))
    };
    kind.and_then(|kind| kind.paths.first())
        .is_some_and(|dir| is_script_template(Path::new(dir)))
}

fn argument(value: Value, map: &TemplateMap, rules: &Rules) -> Argument {
    let mut range: Range<usize> = value.syntax().text_range().into();
    let raw = value.syntax().to_string();
    let math = (raw.starts_with("@[")
        || (raw.starts_with(r"@\[") && caller_is_template(&map.source, &value, rules)))
        && raw.ends_with(']');
    let variable = raw.starts_with('@') && !raw.contains('[');
    let (text, escapes) = match raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        Some(inner) => {
            range.start += 1;
            range.end -= 1;
            unquote(inner)
        }
        None => (raw, Vec::new()),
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
        (literal && matches!(map.source, TemplateSource::Local(_))).then(|| map.original(range))
    };
    let source = location.map(|location| ArgumentSource { location, escapes });
    Argument {
        text,
        source,
        math,
        variable,
    }
}

fn arguments(entry: &Entry, map: &TemplateMap, rules: &Rules) -> Option<(Argument, Arguments)> {
    if entry.operator()?.syntax().text() != "=" {
        return None;
    }
    let mut args = Arguments::new();
    let path = match entry.value()? {
        value @ Value::Scalar(_) => argument(value, map, rules),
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
                args.insert(name, argument(value, map, rules));
            }
            args.remove("script")?
        }
        _ => return None,
    };
    Some((path, args))
}

struct ResolvedScript {
    source: TemplateSource,
    body: Arc<str>,
    args: Arguments,
}

pub(super) struct Expander<'a> {
    db: &'a dyn Database,
    project: Project,
    pub sites: std::collections::HashSet<Location>,
    pub stats: InlineStats,
    pub diagnostics: Vec<Diagnostic>,
}

// Keep only pending calls, so the syntax tree can be released as soon as
// the last call starts, even if that call expands into a long chain.
fn calls(root: Root) -> std::vec::IntoIter<Entry> {
    let mut nodes = root.syntax().preorder();
    let mut calls = Vec::new();
    while let Some(event) = nodes.next() {
        if let WalkEvent::Enter(node) = event
            && let Some(entry) = Entry::cast(node)
            && entry
                .key()
                .is_some_and(|key| key.syntax().text() == "inline_script")
        {
            // A call's arguments are data, even if the call cannot expand.
            nodes.skip_subtree();
            calls.push(entry);
        }
    }
    calls.into_iter()
}

struct Frame<'a> {
    source: Cow<'a, str>,
    pending: std::vec::IntoIter<Entry>,
    template: TemplateMap,
    start: usize,
    calls: Vec<Edit<usize>>,
}

impl Frame<'_> {
    fn script(source: TemplateSource, script: Substituted, start: usize) -> Self {
        let pending = if script.text.contains("inline_script") {
            calls(parse_syntax(&script.text, Mode::Plain).root())
        } else {
            Default::default()
        };
        Self {
            source: Cow::Owned(script.text),
            pending,
            template: TemplateMap {
                source,
                edits: script.edits.into_boxed_slice(),
                deferred: script.deferred.into_boxed_slice(),
            },
            start,
            calls: vec![],
        }
    }

    fn finish(self, text: &mut String) -> ScriptMap {
        text.push_str(&self.source[cursor(&self.calls)..]);
        ScriptMap {
            template: self.template,
            calls: self.calls.into_boxed_slice(),
        }
    }

    fn insert_script(
        &mut self,
        input: Range<usize>,
        child: Frame,
        text: &mut String,
        scripts: &mut Vec<ScriptMap>,
    ) {
        // All scripts write to one buffer, but each map uses local offsets.
        let start = child.start - self.start;
        let map = child.finish(text);
        // Keep a trailing comment from swallowing the caller's next entry.
        text.push('\n');
        self.calls.push(Edit {
            input,
            output: start..text.len() - self.start,
            replacement: scripts.len(),
        });
        scripts.push(map);
    }
}

impl<'a> Expander<'a> {
    pub fn new(db: &'a dyn Database, project: Project) -> Self {
        Self {
            db,
            project,
            sites: Default::default(),
            stats: Default::default(),
            diagnostics: vec![],
        }
    }

    fn resolve(
        &mut self,
        entry: &Entry,
        template: &TemplateMap,
        callers: &[(Frame<'_>, Range<usize>)],
    ) -> Option<ResolvedScript> {
        let Some((script, args)) = arguments(entry, template, self.project.rules(self.db)) else {
            self.stats.invalid_call += 1;
            return None;
        };
        let path = script.text.replace('\\', "/");
        if path.contains('$') {
            self.stats.missing_parameter += 1;
            return None;
        }
        if let Some(&file) = scripts(self.db, self.project).get(&path) {
            return Some(ResolvedScript {
                source: TemplateSource::Local(file.path(self.db).clone()),
                body: file.text(self.db).clone(),
                args,
            });
        }
        if self.project.conflicting_scripts(self.db).contains(&path) {
            self.diagnostics.push(Diagnostic {
                code: Code::ConflictingInlineScript,
                severity: Severity::Warning,
                location: template.original(entry.syntax().text_range().into()),
                arguments: vec![crate::Argument::Id(path)],
                scope_source: None,
                related: vec![],
            });
            self.stats.external_script += 1;
            return None;
        }
        if !*self.project.missing_dependency(self.db)
            && let Some(body) = self.project.external_scripts(self.db).get(&path)
        {
            return Some(ResolvedScript {
                source: TemplateSource::External {
                    name: path,
                    call: template.original(entry.syntax().text_range().into()),
                },
                body: body.clone(),
                args,
            });
        }
        if self
            .project
            .libraries(self.db)
            .any(|facts| facts.inline_scripts.contains(&path))
        {
            self.stats.external_script += 1;
        } else {
            self.stats.missing_script += 1;
            if self.project.checks_references(self.db) && !path.starts_with('@') {
                let file = format!("common/inline_scripts/{path}.txt");
                if !self.project.has_file(self.db, &file) {
                    self.diagnostics.push(Diagnostic {
                        code: Code::MissingFile,
                        severity: Severity::Error,
                        location: script.source.map_or_else(
                            || template.original(entry.syntax().text_range().into()),
                            |source| source.location,
                        ),
                        arguments: vec![crate::Argument::Id(file)],
                        scope_source: None,
                        related: callers
                            .first()
                            .map(|(root, span)| root.template.original(span.clone()))
                            .into_iter()
                            .collect(),
                    });
                }
            }
        }
        None
    }

    pub fn file(
        &mut self,
        source: &str,
        path: &Path,
        root: Root,
        depth_limit: usize,
    ) -> Option<Expanded> {
        if !source.contains("inline_script") {
            return None;
        }

        let mut current = Frame {
            source: Cow::Borrowed(source),
            pending: calls(root),
            template: TemplateMap {
                source: TemplateSource::Local(path.into()),
                edits: Box::default(),
                deferred: Box::default(),
            },
            start: 0,
            calls: vec![],
        };
        let mut callers: Vec<(Frame, Range<usize>)> = Vec::new();
        let mut remaining = 0;
        let mut max_depth = 0;
        let mut text = String::new();
        let mut scripts = Vec::new();

        loop {
            let Some(entry) = current.pending.next() else {
                let Some((mut caller, span)) = callers.pop() else {
                    break;
                };
                caller.insert_script(span, current, &mut text, &mut scripts);
                current = caller;
                continue;
            };

            let Some(ResolvedScript { source, body, args }) =
                self.resolve(&entry, &current.template, &callers)
            else {
                continue;
            };
            let span: Range<usize> = entry.syntax().text_range().into();
            let site = current.template.original(span.clone());
            if callers.is_empty() {
                remaining = MAX_EXPANSIONS;
            }
            let exhausted = if remaining == 0 {
                Some(&mut self.stats.work_limit)
            } else if callers.len() >= depth_limit {
                Some(&mut self.stats.depth_limit)
            } else {
                None
            };
            if let Some(count) = exhausted {
                *count += 1;
                let (root, call) = &callers[0];
                self.diagnostics.push(Diagnostic {
                    code: Code::NestingLimit,
                    severity: Severity::Error,
                    location: site,
                    arguments: vec![],
                    scope_source: None,
                    related: vec![root.template.original(call.clone())],
                });
                continue;
            }

            remaining -= 1;
            self.stats.expanded += 1;
            self.sites.insert(site);
            text.push_str(&current.source[cursor(&current.calls)..span.start]);
            callers.push((current, span));
            max_depth = max_depth.max(callers.len());

            let script = substitute(&body, &args);
            current = Frame::script(source, script, text.len());
        }

        if scripts.is_empty() {
            return None;
        }
        let root = current.finish(&mut text);
        Some(Expanded {
            max_depth,
            text,
            map: SourceMap::Inline(InlineMap {
                root,
                scripts: scripts.into_boxed_slice(),
            }),
        })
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
        let diagnostic = &mut result[index];
        if repeated {
            // Repeated calls can point to the same script parameter use.
            let mut seen = std::collections::HashSet::new();
            diagnostic.related.retain(|site| seen.insert(site.clone()));
        } else {
            std::mem::swap(&mut diagnostic.location, &mut diagnostic.related[0]);
        }
    }
    result
}
