use crate::scope::{ArgumentScope, ScopeSlot, ScopeType};
use pdxscript::script::syntax::{Function, Kind};
#[cfg(feature = "vanilla-cache")]
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Remove the delimiters of one quoted scalar, retaining all escapes.
pub fn scalar_contents(raw: &str) -> &str {
    raw.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(raw)
}

/// Yield the byte span, name and optional native default of each substitution
/// in one script token. Ignore unmatched dollar signs and invalid names.
pub fn script_substitutions(
    text: &str,
) -> impl Iterator<Item = (std::ops::Range<usize>, &str, Option<&str>)> {
    let mut rest = text;
    std::iter::from_fn(move || {
        loop {
            let (_, tail) = rest.split_once('$')?;
            let (parameter, suffix) = tail.split_once('$')?;
            let (name, default) = parameter
                .split_once('|')
                .map_or((parameter, None), |(name, value)| (name, Some(value)));
            if !pdxscript::script::is_param_name(name) {
                rest = tail;
                continue;
            }
            let start = text.len() - tail.len() - 1;
            let end = text.len() - suffix.len();
            rest = suffix;
            return Some((start..end, name, default));
        }
    })
}

/// Written defaults applied to the substitutions in a function body.
#[derive(Default)]
pub struct ScriptDefaults(BTreeMap<String, String>);

impl ScriptDefaults {
    /// Keep the spelling of each default, including its quote delimiters.
    pub fn from_function(function: &Function) -> Self {
        Self::from_function_with(function, |_| None)
    }

    /// Render defaults with any compiler replacements at their source locations.
    pub fn from_function_with(
        function: &Function,
        replacement: impl Fn(&pdxscript::script::syntax::SyntaxNode) -> Option<String>,
    ) -> Self {
        Self(
            function
                .parameters()
                .filter_map(|parameter| {
                    let value = parameter.default_value()?;
                    Some((
                        parameter.name()?.text().to_owned(),
                        replacement(value.syntax()).unwrap_or_else(|| value.syntax().to_string()),
                    ))
                })
                .collect(),
        )
    }

    /// Visit the native spelling in pieces so analysis can measure the same
    /// substitutions as the emitter without building the expanded token.
    pub fn write_token(&self, kind: Kind, raw: &str, mut write: impl FnMut(&str)) {
        if self.0.is_empty()
            || !matches!(
                kind,
                Kind::Word | Kind::Quoted | Kind::NativeMath | Kind::RawText
            )
        {
            write(raw);
            return;
        }
        let mut start = 0;
        let mut quote = false;
        for (span, name, fallback) in script_substitutions(raw) {
            let Some(value) = self.0.get(name).filter(|_| fallback.is_none()) else {
                continue;
            };
            // Keep a quoted default inside the substitution's string. A bare
            // word needs its own quotes when the default contains spaces.
            if kind == Kind::Word && value.starts_with('"') && !quote {
                write("\"");
                quote = true;
            }
            let end = span.end - 1;
            write(&raw[start..end]);
            write("|");
            write(scalar_contents(value));
            start = end;
        }
        write(&raw[start..]);
        if quote {
            write("\"");
        }
    }
}

/// Local script signatures by registry kind (scripted_trigger or scripted_effect), then ID.
pub type ScriptSignatures = BTreeMap<String, BTreeMap<String, ScriptSignature>>;

/// The argument states that select a conditional region. An omitted argument
/// can select a different branch from an explicit `no` after forwarding.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RegionTest {
    /// The required truth of a supplied argument, or None if it must be absent.
    pub supplied: Option<bool>,
    /// Whether the region runs when the caller omits the argument.
    pub omitted: bool,
}

impl RegionTest {
    pub(crate) fn direct(positive: bool) -> Self {
        Self {
            supplied: Some(positive),
            omitted: !positive,
        }
    }

    pub(crate) fn intersect(self, other: Self) -> Option<Self> {
        let supplied = self.supplied.filter(|&v| other.supplied == Some(v));
        let omitted = self.omitted && other.omitted;
        (supplied.is_some() || omitted).then_some(Self { supplied, omitted })
    }
}

/// A typed substitution whose guard or scope changes how an argument is
/// checked. No source locations, default values or script text are exported.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ArgumentCheck {
    /// Required region tests by argument name. An empty map means always.
    pub when: BTreeMap<String, RegionTest>,
    /// How to evaluate a relative selector at this use. Sort shallower
    /// contexts first so failures prefer a use closer to the caller.
    pub scope: ArgumentScope,
    /// Before applying `scope`, evaluate these calls in order. Each set
    /// holds alternative paths through a single body. Keeping the selectors
    /// of each path together preserves references to earlier selections.
    pub steps: Vec<BTreeSet<NameScope>>,
    /// The expected type at this use of the argument.
    pub ty: ParameterType,
}

/// Extra checks by parameter. Omitted parameters use their signature type
/// in the call context. An empty set means no use is certain.
pub type ParameterChecks = BTreeMap<String, BTreeSet<ArgumentCheck>>;

/// Substitution checks by registry kind, then script ID.
pub type ScriptArgumentChecks = BTreeMap<String, BTreeMap<String, ParameterChecks>>;

/// Names constructed by a scripted trigger or effect, by registry kind and ID.
pub type ScriptNameTemplates = BTreeMap<String, BTreeMap<String, BTreeSet<NameTemplate>>>;

/// A single name use. Library facts contain no body, call sites or source paths.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct NameTemplate {
    /// Registry, enum, value set or script kind expected by this use.
    pub kind: String,
    /// How to check the result of substitution.
    pub role: NameRole,
    /// The fragments that make up the name and the conditions on its use.
    pub pattern: NamePattern,
}

/// A name token, optionally guarded by native parameter tests.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct NamePattern {
    /// Name fragments in substitution order.
    pub parts: Vec<NamePart>,
    /// Tests that must hold before this name can be resolved.
    pub when: BTreeMap<String, RegionTest>,
    /// A use reached through a computed call only applies when the command
    /// fragments select this script. No argument block needs to be retained.
    pub commands: BTreeMap<Vec<NamePart>, String>,
}

/// One fragment in a name. A library retains only literals and parameter names.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NamePart {
    Literal(String),
    Parameter {
        name: String,
        /// Present only during analysis of the source project.
        fallback: Option<String>,
    },
    /// An omitted argument supplied by a local callee's fallback.
    Default(String),
}

/// The scope at a name use, relative to one scripted call. If a slot
/// comes from a parameter, evaluate the selector where the block opens.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct NameScope {
    pub context: ArgumentScope,
    /// Selectors in block order. Each selector can read earlier results.
    pub selectors: Vec<(Vec<NamePart>, ArgumentScope)>,
}

/// What a name denotes after applying the arguments of a call.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NameRole {
    /// A name passed to a second script. Keep only the arguments used by
    /// name templates so a mod can supply its own definition of that script.
    Forward {
        scope: NameScope,
        arguments: BTreeMap<String, NamePattern>,
    },
    /// Declare the name in the given set and any additional sets.
    Set(Vec<String>),
    /// Save a local or global event target in the context of its use.
    Save(Vec<NameScope>),
    /// Look up a name accepted by one of the field's alternatives.
    Read(Vec<NameAlternative>),
    /// Look up a definition, complex enum member or localization key.
    Reference(Vec<NameAlternative>),
    /// Check a command in the context of its use. A computed setter such
    /// as `set_$TYPE$_flag` can also select the kind of its name operand.
    Command {
        scope: Vec<NameScope>,
        operand: Option<NamePattern>,
    },
    /// The scope after `@` in a dynamic flag, independent of the family name.
    FlagScope(Vec<NameScope>),
}

/// Other ways a rule can accept the same name, such as a star flag or a precursor.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NameAlternative {
    Set(String),
    Id(String),
    Literal(String),
    Scope,
}

/// The signature and per-use checks visible to a call in this project.
#[derive(Clone, Copy, Debug)]
pub struct CallableScript<'a> {
    /// Scope requirements and the summarized type of each parameter.
    pub signature: &'a ScriptSignature,
    /// Additional checks for conditional uses and relative scopes.
    pub argument_checks: Option<&'a ParameterChecks>,
    /// Checks that require a concrete argument spelling.
    pub name_templates: Option<&'a BTreeSet<NameTemplate>>,
    pub(crate) sources: Option<&'a BTreeSet<String>>,
}

/// Counts of local script bodies by their inferred current scope.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScriptInferenceCoverage {
    /// THIS is restricted to a known set of types.
    pub narrowed: usize,
    /// The body imposes no restriction on THIS.
    pub unrestricted: usize,
    /// The requirement on THIS could not be determined.
    pub unknown: usize,
}

/// Verification of scripted calls in the current project, for one script kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScriptVerificationCoverage {
    /// Local declarations, including duplicate IDs.
    pub definitions: usize,
    /// Local definitions called at least once with a known THIS.
    pub called: usize,
    /// Calls with one or more incompatible slots, including calls to libraries.
    pub contradictions: usize,
}

/// The contract of a scripted trigger or effect, whether declared or inferred.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptSignature {
    /// Requirements on the incoming scope slots. Omitted slots are unrestricted.
    pub scopes: BTreeMap<ScopeSlot, ScopeType>,
    /// All script parameters, including names used only in presence tests.
    pub parameters: BTreeMap<String, ScriptParameter>,
}

impl ScriptSignature {
    /// An unknown requirement is distinct from an unrestricted slot.
    pub fn scope(&self, slot: ScopeSlot) -> &ScopeType {
        self.scopes.get(&slot).unwrap_or(&ScopeType::Any)
    }
}

/// One argument in a script signature. Defaults belong to the body only.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptParameter {
    /// Most specific type consistent with the parameter's uses.
    pub ty: ParameterType,
    /// When a caller must supply this argument.
    pub required: Required,
}

/// A constraint on a script argument.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ParameterType {
    /// No type could be determined.
    Unknown,
    /// A single token or part of a name.
    Token,
    /// Ordinary character data.
    String,
    /// Localized display text.
    Text,
    /// An existing localization key.
    LocalizationKey,
    /// A rule pattern whose `$` placeholders receive the argument before lookup.
    LocalizationTemplate(String),
    /// A whole number.
    Int,
    /// An integral or fractional number.
    Float,
    /// A yes or no value.
    Bool,
    /// A game ID of the named kind.
    Id(String),
    /// A name used in one or more script-defined sets, such as country flags.
    Name(BTreeSet<String>),
    /// A reference to a scope accepted by the rule.
    Scope(ScopeType),
    /// Conditions inserted at the given current scope.
    Trigger(ScopeType),
    /// Actions inserted at the given current scope.
    Effect(ScopeType),
    /// Alternative forms accepted at the same use, such as a Boolean or a building ID.
    OneOf(Vec<ParameterType>),
}

impl ParameterType {
    pub(crate) fn script(&self) -> Option<(&'static str, &ScopeType)> {
        match self {
            Self::Trigger(scope) => Some(("trigger", scope)),
            Self::Effect(scope) => Some(("effect", scope)),
            _ => None,
        }
    }

    /// Whether this type can interpret a relative scope selector.
    pub fn reads_scope(&self) -> bool {
        match self {
            Self::Scope(_) => true,
            Self::OneOf(options) => options.iter().any(Self::reads_scope),
            _ => false,
        }
    }
}

/// The condition under which a script parameter is required.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Required {
    /// The argument cannot be omitted.
    Always,
    /// The argument can always be omitted.
    Never,
    /// The named argument is supplied and is not `no`.
    Present(String),
    /// The named argument is absent or set to `no`.
    Absent(String),
    /// Every condition must hold.
    All(Vec<Required>),
    /// At least one condition must hold.
    Any(Vec<Required>),
}
