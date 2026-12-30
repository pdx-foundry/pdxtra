use super::*;
use crate::{Code, Database as Engine, File, localization};

/// A proven selection and the distinct physical tokens that must change together.
/// All ranges are UTF-8 byte offsets in this revision of the project.
#[derive(Debug)]
pub struct Rename {
    pub selection: Range<usize>,
    pub locations: Vec<Location>,
}

/// Prepare with no replacement, or validate a complete rename against current inputs.
/// The caller must also verify file ownership, write access and document versions.
pub fn rename_at(
    db: &dyn Database,
    project: Project,
    path: &Path,
    offset: usize,
    replacement: Option<&str>,
) -> Result<Rename, &'static str> {
    coverage(db, project)?;
    let index = navigation(db, project);
    let selected = index
        .at(path, offset)
        .min_by_key(|site| site.range.len())
        .ok_or("Select a project ID at its declaration or use")?;
    let (kind, _) = split_kind(&selected.key.0);
    let old = selected.key.1.as_str();
    if reserved(db, project, kind, old) {
        return Err("The ID belongs to a game rule, Stellaris or a dependency");
    }
    let key = (kind.to_owned(), old.to_owned());
    if !index.declarations.contains_key(&key) {
        return Err("No project declaration resolves this use");
    }
    if let Some(new) = replacement {
        if !valid(kind, old, new) {
            return Err("Invalid ID spelling for this game kind");
        }
        if new == old
            || reserved(db, project, kind, new)
            || index
                .occurrences
                .values()
                .flatten()
                .any(|s| s.matches(kind, new))
            || fields::index(db, project, true)
                .get(kind)
                .is_some_and(|ids| ids.contains_key(new))
        {
            return Err("The new ID is already used in this game kind");
        }
    }
    for id in std::iter::once(old).chain(replacement) {
        if index.ambiguous.contains(&(kind.into(), id.into())) {
            return Err("A field accepts this ID with more than one meaning");
        }
        if kind.ends_with("_flag")
            && (fields::numeric_family(id).is_some_and(|base| {
                index.declarations.contains_key(&(kind.into(), base.into()))
                    || reserved(db, project, kind, base)
            }) || (id.ends_with('_')
                && index.occurrences.values().flatten().any(|site| {
                    site.key.0 == kind && fields::numeric_family(&site.key.1) == Some(id)
                })))
        {
            return Err("A numeric flag can refer to this dynamic flag family");
        }
    }
    check_localization(db, project, index, kind, old, replacement)?;
    let files: BTreeMap<_, _> = project.files(db).iter().map(|&f| (f.path(db), f)).collect();
    let mut locations = Vec::new();
    let mut declarations = 0;
    let mut selection = None;
    for (source, sites) in &index.occurrences {
        db.unwind_if_revision_cancelled();
        for site in sites.iter().filter(|s| s.matches(kind, old)) {
            if site.indirect {
                return Err("An inline script uses this ID outside the project");
            }
            if site.role == Role::Declaration && site.key.0 == kind {
                declarations += 1;
            }
            let file = *files.get(source).ok_or("A use has no project source")?;
            let text = file.text(db);
            if generated_text(site, text) {
                return Err("Inline text supplies a generated localization key");
            }
            let range = literal_range(text, site, old)?;
            if sites.iter().any(|other| {
                other.range.start < range.end
                    && range.start < other.range.end
                    && (!other.matches(kind, old) || other.range != site.range)
                    && !generated_text(other, text)
            }) {
                return Err("An overlapping use has another meaning or spelling");
            }
            if source == path && range.contains(&offset) {
                selection = Some(range.clone());
            }
            locations.push(Location {
                path: source.clone(),
                range,
            });
        }
    }
    if declarations > 1 && kind != KEY {
        return Err("Competing project declarations have this ID");
    }
    let plan = Rename {
        selection: selection.ok_or("Select the exact ID spelling")?,
        locations: unique_locations(locations),
    };
    if let Some(new) = replacement {
        verify_rewrite(db, project, index, &plan, kind, old, new)?;
    }
    Ok(plan)
}

impl Occurrence {
    fn matches(&self, kind: &str, id: &str) -> bool {
        self.key.1 == id && split_kind(&self.key.0).0 == kind
    }
}

fn generated_text(site: &Occurrence, text: &str) -> bool {
    site.role == Role::Declaration
        && site.key.0 == KEY
        && text
            .get(site.range.clone())
            .is_some_and(|s| s.starts_with('"'))
}

fn literal_range(text: &str, site: &Occurrence, id: &str) -> Result<Range<usize>, &'static str> {
    let mut range = site.range.clone();
    if let Some(raw) = text.get(range.clone())
        && raw.starts_with('"')
        && raw.ends_with('"')
        && raw.len() >= 2
    {
        range.start += 1;
        range.end -= 1;
    }
    if id.is_empty() || text.get(range.clone()) != Some(id) || id.contains(['$', '@', '[', ']']) {
        return Err("A computed or generated name has no single editable spelling");
    }
    Ok(range)
}

fn valid(kind: &str, old: &str, id: &str) -> bool {
    if !localization::valid_key(id)
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    {
        return false;
    }
    if kind == "event" {
        return id.rsplit_once('.').is_some_and(|(namespace, number)| {
            !namespace.is_empty()
                && old.rsplit_once('.').is_some_and(|(ns, _)| ns == namespace)
                && !number.is_empty()
                && number.bytes().all(|b| b.is_ascii_digit())
        });
    }
    id.bytes().any(|c| c.is_ascii_alphanumeric())
}

fn reserved(db: &dyn Database, project: Project, kind: &str, id: &str) -> bool {
    if let Some(category) = kind.strip_prefix("scripted_")
        && crate::registry::rule_tables(db, project)
            .borrow_dependent()
            .aliases
            .get(category)
            .is_some_and(|aliases| aliases.literal.contains_key(&id.to_ascii_lowercase()))
    {
        return true;
    }
    fields::predefined_values(db, project)
        .get(kind)
        .is_some_and(|values| values.contains(id))
        || project.libraries(db).any(|lib| {
            lib.ids.get(kind).is_some_and(|ids| ids.contains_key(id))
                || lib
                    .values
                    .get(kind)
                    .is_some_and(|values| values.contains(id))
                || (kind == KEY
                    && (lib.localization.usable.contains_key(id)
                        || lib.localization.incomplete.contains_key(id)))
        })
}

fn coverage(db: &dyn Database, project: Project) -> Result<(), &'static str> {
    if *project.missing_dependency(db) {
        return Err("A project dependency is unavailable");
    }
    if !project.is_full(db)
        || project.files(db).iter().any(|&file| {
            *file.unreadable(db)
                || (crate::outside_build(db, project, file) && !file.text(db).trim().is_empty())
        })
    {
        return Err("Project analysis is incomplete");
    }
    let stats = &definitions(db, project).inline;
    if stats.external_script
        + stats.missing_script
        + stats.missing_parameter
        + stats.invalid_call
        + stats.depth_limit
        + stats.work_limit
        != 0
    {
        return Err("An inline script could not be fully expanded");
    }
    let report = crate::diagnostic_report(db, project);
    if report.suppressed != 0 {
        return Err("Suppressed diagnostics prevent a complete rename check");
    }
    for diagnostic in &report.diagnostics {
        match diagnostic.code {
            Code::MissingField
            | Code::MissingTexture
            | Code::MissingFile
            | Code::OutsideBuild
            | Code::UnusedParameter
            | Code::RedundantScopeCast
            | Code::UnusedSuppression
            | Code::LocalizationMissingBom
            | Code::LocalizationLanguageMismatch => {}
            Code::UnknownReference
                if diagnostic
                    .arguments
                    .contains(&crate::Argument::ExpectedKind(KEY.into())) => {}
            _ => return Err("Resolve incomplete or ambiguous project diagnostics before renaming"),
        }
    }
    Ok(())
}

// Fixed localization rules introduce implicit reads in both directions.
// A key cannot move independently of the ID that supplies it.
fn check_localization(
    db: &dyn Database,
    project: Project,
    index: &Navigation,
    kind: &str,
    old: &str,
    new: Option<&str>,
) -> Result<(), &'static str> {
    for (owner, ids) in &definitions(db, project).index {
        if owner != kind && kind != KEY {
            continue;
        }
        let Some(rule) = project.rules(db).kinds.get(owner) else {
            continue;
        };
        for (id, items) in ids {
            if kind != KEY && id != old {
                continue;
            }
            for item in items {
                for field in localization::fixed_rules(rule, item) {
                    let linked = |name: &str| {
                        let key = localization::derived_key(&field.value_form, name);
                        if kind == KEY {
                            key == old || Some(key.as_str()) == new
                        } else {
                            reserved(db, project, KEY, &key)
                                || index
                                    .occurrences
                                    .values()
                                    .flatten()
                                    .any(|s| s.matches(KEY, &key))
                        }
                    };
                    let linked = std::iter::once(id.as_str())
                        .chain(new.filter(|_| kind != KEY))
                        .any(|name| {
                            linked(name)
                                || localization::basic_leader_trait(rule, name, item)
                                    .is_some_and(linked)
                        });
                    if linked {
                        return Err("A localization key depends on this ID");
                    }
                }
            }
        }
    }
    if definitions(db, project)
        .index
        .get(kind)
        .is_some_and(|ids| ids.contains_key(old))
    {
        for &file in project.files(db) {
            for entry in &fields::inline_entries(db, project, file).entries {
                if entry.script.as_ref().is_some_and(|s| {
                    s.pin.is_none()
                        && s.value
                            .strip_prefix(old)
                            .is_some_and(|suffix| suffix.starts_with('.'))
                }) {
                    return Err("This ID generates an inline localization key");
                }
            }
        }
    }
    Ok(())
}

// Reparse in isolation. A different spelling can select another field alternative,
// shadow a command or change the meaning of a shared argument.
fn verify_rewrite(
    db: &dyn Database,
    project: Project,
    before: &Navigation,
    plan: &Rename,
    kind: &str,
    old: &str,
    new: &str,
) -> Result<(), &'static str> {
    let fresh = Engine::default();
    let mut edits = BTreeMap::new();
    for loc in &plan.locations {
        edits
            .entry(&loc.path)
            .or_insert_with(Vec::new)
            .push(loc.range.clone());
    }
    let files = project
        .files(db)
        .iter()
        .map(|file| {
            db.unwind_if_revision_cancelled();
            let path = file.path(db);
            let mut text = file.text(db).clone();
            if let Some(ranges) = edits.get(path) {
                let mut updated = text.to_string();
                for range in ranges.iter().rev() {
                    updated.replace_range(range.clone(), new);
                }
                text = updated.into();
            }
            File::new(&fresh, path.clone(), text)
        })
        .collect();
    let candidate = Project::builder(project.entry(db).clone(), files, project.rules(db).clone())
        .require_entry(*project.require_entry(db))
        .inventory(project.inventory(db).clone())
        .exclude(project.exclude(db).clone())
        .outputs(project.outputs(db).clone())
        .vanilla(project.vanilla(db).clone())
        .dependencies(project.dependencies(db).clone())
        .external_scripts(project.external_scripts(db).clone())
        .conflicting_scripts(project.conflicting_scripts(db).clone())
        .complete(*project.complete(db))
        .new(&fresh);
    let after = salsa::attach_allow_change(&fresh, || {
        coverage(&fresh, candidate)?;
        Ok::<_, &'static str>(navigation(&fresh, candidate))
    })?;
    db.unwind_if_revision_cancelled();
    if after.ambiguous.contains(&(kind.into(), new.into())) {
        return Err("The new ID would be ambiguous in a field");
    }
    if before.occurrences.len() != after.occurrences.len() {
        return Err("The replacement would change which files contain IDs");
    }
    for (path, sites) in &before.occurrences {
        db.unwind_if_revision_cancelled();
        let ranges = edits.get(path).map_or(&[][..], Vec::as_slice);
        let shift = |offset: usize| {
            let count = ranges.partition_point(|r| r.end <= offset);
            offset - count * old.len() + count * new.len()
        };
        let signatures = |sites: &[Occurrence], original: bool| {
            let mut result = Vec::with_capacity(sites.len());
            for site in sites {
                let mut key = site.key.clone();
                if original && site.matches(kind, old) {
                    key.1 = new.into();
                }
                let mut span = site.range.clone();
                if original {
                    span = shift(span.start)..shift(span.end);
                }
                result.push((span.start, span.end, key, site.role, site.indirect));
            }
            result.sort_unstable();
            result
        };
        let current = after.occurrences.get(path).ok_or("A source lost its IDs")?;
        if signatures(sites, true) != signatures(current, false) {
            return Err("The replacement would change which IDs resolve");
        }
    }
    Ok(())
}
