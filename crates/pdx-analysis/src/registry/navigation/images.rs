//! Resolve an author token against the same sprite graph and file inventory as the checker.
use super::{navigation, split_kind};
use crate::{
    AssetDefinition, AssetReference, Assets, Facts, File, FileInventory, Project, asset_definitions,
};
use salsa::Database;
use std::{
    collections::HashSet,
    ops::Range,
    path::{Component, Path},
};

/// A texture in an indexed provider. The caller owns access to the actual filesystem.
pub struct ImagePreview<'a> {
    pub range: Range<usize>,
    pub path: &'a Path,
    /// None for a file supplied by the current project.
    pub provider: Option<&'a Facts>,
}

struct Source<'a> {
    provider: Option<&'a Facts>,
    assets: &'a Assets,
    inventory: &'a FileInventory,
}

impl<'a> Source<'a> {
    fn library(facts: &'a Facts) -> Self {
        Self {
            provider: Some(facts),
            assets: &facts.assets,
            inventory: &facts.inventory,
        }
    }
}

struct Sources<'a> {
    db: &'a dyn Database,
    project: Project,
}

impl<'a> Sources<'a> {
    // Look up the sprite and its texture independently. A mod can replace
    // just the texture of a vanilla sprite. Dependencies have no known order.
    fn find<T>(&self, lookup: impl Fn(Source<'a>) -> Option<T>) -> Option<T> {
        let project = self.project;
        let db = self.db;
        if let Some(local) = lookup(Source {
            provider: None,
            assets: asset_definitions(db, project),
            inventory: project.inventory(db),
        }) {
            return Some(local);
        }
        let mut matches = project
            .dependencies(db)
            .iter()
            .filter_map(|(_, facts)| lookup(Source::library(facts)));
        if let Some(first) = matches.next() {
            return matches.next().is_none().then_some(first);
        }
        lookup(Source::library(project.vanilla(db).as_ref()?))
    }

    fn sprite(&self, name: &str, mut subtype: Option<&str>) -> Option<&'a str> {
        let mut name = name;
        let mut seen = HashSet::new();
        while seen.insert(name) {
            self.db.unwind_if_revision_cancelled();
            let definitions = self.find(|source| source.assets.get("sprite")?.get(name))?;
            let mut candidates = definitions
                .iter()
                .filter(|definition| subtype.is_none_or(|ty| definition.subtypes.contains(ty)));
            let definition = candidates.next()?;
            if candidates.next().is_some() {
                return None;
            }
            if let Some(path) = texture(definition) {
                return Some(path);
            }
            name = definition
                .relationships
                .iter()
                .find_map(|link| match link {
                    AssetReference::ParentSprite(id) | AssetReference::SpriteSheet(id) => {
                        Some(id.as_str())
                    }
                    _ => None,
                })?;
            subtype = None;
        }
        None
    }

    fn texture(&self, path: &str) -> Option<(&'a Path, Option<&'a Facts>)> {
        let path = path.replace('\\', "/");
        let (stem, extension) = path.rsplit_once('.')?;
        if !super::assets::is_image(&path)
            || !Path::new(&path)
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            return None;
        }
        let resolved =
            if extension.eq_ignore_ascii_case("tga") && !self.project.has_file(self.db, &path) {
                format!("{stem}.dds")
            } else {
                path
            };
        self.find(|source| {
            let path = source.inventory.resolve(&resolved)?;
            Some((path, source.provider))
        })
    }
}

impl crate::CompletionImage {
    /// Resolve only the selected suggestion, against the latest project snapshot.
    pub fn resolve<'db>(
        &self,
        db: &'db dyn Database,
        project: Project,
    ) -> Option<(&'db Path, Option<&'db Facts>)> {
        let sources = Sources { db, project };
        let texture = match self {
            Self::Sprite { name, subtype } => sources.sprite(name, subtype.as_deref())?,
            Self::Texture(path) => path,
        };
        sources.texture(texture)
    }
}

fn texture(definition: &AssetDefinition) -> Option<&str> {
    definition.relationships.iter().find_map(|link| match link {
        AssetReference::SpriteTexture(path) => Some(path.as_str()),
        _ => None,
    })
}

/// Resolve only typed sprite occurrences and image-valued file references.
/// Never interpret arbitrary strings, comments or unrelated IDs as files.
pub fn image_preview(
    db: &dyn Database,
    project: Project,
    file: File,
    offset: usize,
) -> Option<ImagePreview<'_>> {
    let path = file.path(db);
    if crate::outside_build(db, project, file) || pdx_localization::is_localization(path) {
        return None;
    }
    let index = navigation(db, project);
    let sources = Sources { db, project };
    let mut direct = index
        .textures
        .get(path)
        .into_iter()
        .flatten()
        .filter(|(range, _)| range.contains(&offset));
    let (range, texture) = if let Some((range, first)) = direct.next() {
        if direct.any(|(_, other)| other != first) {
            return None;
        }
        (range, first.as_str())
    } else {
        let mut sprites = index
            .at(path, offset)
            .filter(|site| !site.indirect && split_kind(&site.key.0).0 == "sprite");
        let first = sprites.next()?;
        if sprites.any(|site| site.key.1 != first.key.1) {
            return None;
        }
        (
            &first.range,
            sources.sprite(&first.key.1, split_kind(&first.key.0).1)?,
        )
    };
    let (path, provider) = sources.texture(texture)?;
    Some(ImagePreview {
        range: range.clone(),
        path,
        provider,
    })
}
