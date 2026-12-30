//! Record only edits supported by the selected rule forms and original tokens.
use super::super::{Checker, Field};
use super::{Block, Cursor, Entry, File, Kind, Project, RuleValue, Span, analysis, plain, resolve};
use crate::{Code, suggestions::distance};
use pdx_rules::{Expression, Operator};
use salsa::Database;

/// A proposed edit in original UTF-8 bytes. Match the diagnostic code, field
/// and owner/key range against the unsuppressed report before offering it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldFix {
    pub code: Code,
    pub field: String,
    pub diagnostic: Span,
    pub range: Span,
    pub replacement: String,
}

#[salsa::tracked(returns(ref), lru = 8)]
pub fn field_fixes(db: &dyn Database, project: Project, file: File) -> Vec<FieldFix> {
    if crate::outside_build(db, project, file) {
        return vec![];
    }
    let mut cursor = Cursor {
        fix_path: Some(file.path(db).as_path().into()),
        ..Default::default()
    };
    analysis::inspect_source(db, project, file, &mut cursor);
    cursor.fixes
}

fn word(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

impl Checker<'_> {
    pub(in crate::registry::fields) fn collect_fixes(&mut self, block: &Block) {
        let Some(path) = self.cursor.as_ref().and_then(|c| c.fix_path.as_deref()) else {
            return;
        };
        // Expansions, quoted scripts and dynamic fields can share an author
        // token or change which fields count toward a requirement.
        if self.item.map.is_some()
            || !self.item.origin.expansion.is_empty()
            || self.item.origin.source.path != path
            || block.dynamic
            || block.open
            || !block.categories.is_empty()
            || block.node.kind() != Kind::Block
        {
            return;
        }
        // Matching is case insensitive, while the rule reader can retain
        // distinct spellings. Never edit a key with competing definitions.
        let mut names = std::collections::BTreeSet::new();
        for field in &block.fields {
            if let Some(name) = field.rule.literal_key()
                && !names.insert(name.to_ascii_lowercase())
            {
                return;
            }
        }
        let mut fixes = Vec::new();
        for entry in block.node.children().filter_map(Entry::cast) {
            if let Some(fix) = self.correction(block, &entry) {
                fixes.push(fix);
            }
        }
        for field in &block.fields {
            if let Some(fix) = self.insertion(block, field)
                && !fixes.iter().any(|other| other.replacement == fix.field)
            {
                fixes.push(fix);
            }
        }
        self.cursor.as_mut().unwrap().fixes.extend(fixes);
    }

    fn correction(&self, block: &Block, entry: &Entry) -> Option<FieldFix> {
        let key = entry.key()?;
        let name = plain::text(key.syntax());
        if !word(&name) || entry.operator()?.syntax().text() != "=" {
            return None;
        }
        let value = entry.value()?;
        let mut best = None;
        let mut nearest = 3;
        for field in &block.fields {
            let candidate = field.rule.literal_key()?;
            let Some(score) = distance(&name, candidate) else {
                continue;
            };
            if score == 0 {
                return None;
            }
            if score > nearest
                || !word(candidate)
                || !field.alternatives.iter().any(|rule| {
                    rule.operator == Some(Operator::Assign)
                        && rule
                            .cardinality
                            .max
                            .is_none_or(|max| field.seen.count + field.possible < max)
                        && self.accepts_form(rule, &value)
                })
            {
                continue;
            }
            best = (score < nearest).then_some(candidate);
            nearest = score;
        }
        let diagnostic = self
            .item
            .origin_at(key.syntax().text_range().into())
            .source
            .range;
        let range = if key.syntax().first_token()?.kind() == Kind::Quoted {
            diagnostic.start + 1..diagnostic.end - 1
        } else {
            diagnostic.clone()
        };
        Some(FieldFix {
            code: Code::UnknownField,
            field: name,
            diagnostic,
            range,
            replacement: best?.into(),
        })
    }

    fn insertion(&self, block: &Block, field: &Field) -> Option<FieldFix> {
        let name = field.rule.literal_key()?;
        if !word(name) || field.possible != 0 || block.owner.is_empty() {
            return None;
        }
        let mut literal = None;
        for rule in &field.alternatives {
            let bounds = &rule.cardinality;
            if bounds.soft_min
                || bounds.min != field.seen.count + 1
                || bounds.max.is_some_and(|max| max < bounds.min)
                || rule.operator != Some(Operator::Assign)
            {
                return None;
            }
            let RuleValue::Scalar(Expression::Literal(value)) = &resolve(self.rules, rule).value
            else {
                return None;
            };
            if !word(value) || literal.is_some_and(|previous| previous != value) {
                return None;
            }
            literal = Some(value);
        }
        let brace = block
            .node
            .first_token()
            .filter(|t| t.kind() == Kind::LBrace)?;
        block
            .node
            .last_token()
            .filter(|t| t.kind() == Kind::RBrace)?;
        let offset = self
            .item
            .origin_at(brace.text_range().into())
            .source
            .range
            .end;
        let space = if brace.next_token()?.kind() != Kind::Whitespace {
            " "
        } else {
            ""
        };
        Some(FieldFix {
            code: Code::MissingField,
            field: name.into(),
            diagnostic: self.item.origin_at(block.owner.clone()).source.range,
            range: offset..offset,
            replacement: format!(" {name} = {}{space}", literal?),
        })
    }
}
