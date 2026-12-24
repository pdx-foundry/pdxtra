use super::plain;
use pdx_rules::{Expression as E, Range, RuleValue, Rules};
use pdxscript::script::syntax::{Kind, Value};

pub(super) fn accepts(rules: &Rules, form: &RuleValue, value: &Value) -> bool {
    let text = match value {
        Value::Scalar(s) => {
            let text = plain::text(s.syntax());
            if deferred(&text) {
                return true;
            }
            Some(text)
        }
        _ => None,
    };
    let RuleValue::Scalar(expr) = form else {
        return text.is_none();
    };
    match expr {
        E::Colour(kind) => colour(value, Some(kind)),
        E::ColourField => colour(value, None),
        E::Literal(word) => text.is_some_and(|s| s.eq_ignore_ascii_case(word)),
        E::Bool => {
            text.is_some_and(|s| s.eq_ignore_ascii_case("yes") || s.eq_ignore_ascii_case("no"))
        }
        E::Int(range) => text
            .and_then(|s| s.parse::<i64>().ok())
            .is_some_and(|n| in_range(n, range)),
        E::Float(range) => text
            .and_then(|s| s.parse::<f64>().ok())
            .is_some_and(|n| n.is_finite() && in_range(n, range)),
        E::PercentageField => text
            .as_deref()
            .and_then(|s| s.strip_suffix('%'))
            .is_some_and(|s| s.parse::<f64>().is_ok_and(f64::is_finite)),
        E::Enum(name) => text.is_some_and(|s| {
            rules.complex_enums.contains_key(name)
                || rules.enums.get(name).is_none_or(|members| {
                    members.iter().any(|member| member.eq_ignore_ascii_case(&s))
                })
        }),
        E::Scalar
        | E::Kind { .. }
        | E::Localisation
        | E::LocalisationSynced
        | E::LocalisationInline
        | E::Filepath(_)
        | E::Icon(_)
        | E::Value(_)
        | E::ValueSet(_)
        | E::Scope(_)
        | E::ScopeGroup(_)
        | E::ScopeField
        | E::ValueField(_)
        | E::IntValueField(_)
        | E::ComplexEnum(_) => text.is_some(),
        // Only use the outer shape, without expanding recursive alias bodies.
        E::SingleAliasRight(name) => rules
            .single_aliases
            .get(name)
            .is_none_or(|alias| !matches!(alias.value, RuleValue::Block(_)) || text.is_none()),
        // Alias expansion and other rule families belong to later checks.
        _ => true,
    }
}

fn deferred(text: &str) -> bool {
    text.starts_with('@')
        || text
            .split_once('$')
            .is_some_and(|(_, tail)| tail.contains('$'))
}

fn in_range<T: PartialOrd + Copy>(n: T, range: &Option<Range<T>>) -> bool {
    range.as_ref().is_none_or(|r| {
        r.min
            .is_none_or(|min| n > min || (!r.min_exclusive && n == min))
            && r.max.is_none_or(|max| n <= max)
    })
}

fn colour(value: &Value, expected: Option<&str>) -> bool {
    let Value::HeadedBlock(headed) = value else {
        return false;
    };
    let (Some(header), Some(block)) = (headed.header(), headed.block()) else {
        return false;
    };
    let kind = plain::text(header.syntax());
    if !matches!(kind.as_str(), "rgb" | "hsv") || expected.is_some_and(|name| name != kind) {
        return false;
    }
    let mut count = 0;
    for item in block.items() {
        if item.kind() != Kind::Scalar {
            return false;
        }
        count += 1;
        let channel = plain::text(&item);
        if deferred(&channel) {
            continue;
        }
        // Vanilla uses brightness above 1 for luminous planets.
        let valid = match kind.as_str() {
            "rgb" => channel.parse::<u8>().is_ok(),
            "hsv" => channel
                .parse::<f64>()
                .is_ok_and(|n| n.is_finite() && n >= 0.0 && (count == 3 || n <= 1.0)),
            _ => false,
        };
        if !valid {
            return false;
        }
    }
    (3..=4).contains(&count)
}
