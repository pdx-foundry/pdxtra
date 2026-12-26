use crate::scope::{ScopeSlot, ScopeType};
use std::collections::{BTreeMap, BTreeSet};

/// Local script signatures by registry kind (scripted_trigger or scripted_effect), then ID.
pub type ScriptSignatures = BTreeMap<String, BTreeMap<String, ScriptSignature>>;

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

/// The contract of a scripted trigger or effect, whether declared or inferred.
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptParameter {
    /// Most specific type consistent with the parameter's uses.
    pub ty: ParameterType,
    /// When a caller must supply this argument.
    pub required: Required,
}

/// A constraint on a script argument.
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

/// The condition under which a script parameter is required.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Required {
    /// The argument cannot be omitted.
    Always,
    /// The argument can always be omitted.
    Never,
    /// The named argument is present.
    Present(String),
    /// The named argument is absent.
    Absent(String),
    /// Every condition must hold.
    All(Vec<Required>),
    /// At least one condition must hold.
    Any(Vec<Required>),
}
