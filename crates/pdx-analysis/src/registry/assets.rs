use super::{Item, file_definitions, plain};
use crate::{File, Project};
use pdx_rules::RegistryKind;
use pdxscript::script::syntax::{Block, Entry, Value};
use salsa::Database;
#[cfg(feature = "vanilla-cache")]
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Project-relative file names, independent of references to those files.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
pub struct FileInventory {
    paths: BTreeSet<String>,
    // Only mixed-case paths need an additional key for lookup.
    folded: BTreeSet<String>,
}

impl FileInventory {
    /// Record a file without reading its contents.
    pub fn insert(&mut self, path: &Path) {
        let path = path.to_string_lossy().replace('\\', "/");
        if path.bytes().any(|byte| byte.is_ascii_uppercase()) {
            self.folded.insert(path.to_ascii_lowercase());
        }
        self.paths.insert(path);
    }

    /// Look up a game-relative path using either separator and ignoring ASCII case.
    pub fn contains(&self, path: &str) -> bool {
        let mut key = path.replace('\\', "/").to_ascii_lowercase();
        while key.contains("//") {
            key = key.replace("//", "/");
        }
        self.paths.contains(&key) || self.folded.contains(&key)
    }

    /// Iterate over distinct paths in stable order with their original spelling.
    pub fn paths(&self) -> impl ExactSizeIterator<Item = &str> {
        self.paths.iter().map(String::as_str)
    }
}

/// Asset roots shared by file discovery, indexing and reference checks.
pub fn is_asset_path(path: &Path) -> bool {
    [
        "interface",
        "gfx",
        "sound",
        "music",
        "fonts",
        "pdx_online_assets/interface",
    ]
    .iter()
    .any(|dir| path.starts_with(dir))
}

/// Whether the rules locate this kind under an asset root.
pub fn is_asset_kind(kind: &RegistryKind) -> bool {
    kind.paths.iter().any(|path| is_asset_path(Path::new(path)))
}

/// Local asset declarations grouped by kind and ID, including duplicates.
pub type Assets = BTreeMap<String, BTreeMap<String, Vec<AssetDefinition>>>;

/// A declaration retains its file so relative audio paths can be resolved later.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct AssetDefinition {
    /// Project-relative path of the declaring script.
    pub path: String,
    /// Subtypes of this declaration, independent of other declarations with the same ID.
    pub subtypes: BTreeSet<String>,
    /// References in source order, whether or not the target exists.
    pub relationships: Vec<AssetReference>,
}

/// A target spelled as in the script, without surrounding quotes.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Debug, PartialEq, Eq, Clone)]
pub enum AssetReference {
    /// A sprite's texture path from the game root.
    SpriteTexture(String),
    /// A sprite from which the declaration inherits.
    ParentSprite(String),
    /// A sprite that supplies the sheet for an individual frame.
    SpriteSheet(String),
    /// A mesh path from the game root.
    MeshFile(String),
    /// A texture name in a mesh settings block.
    MeshTexture(String),
    /// The mesh named by a model entity.
    Mesh(String),
    /// A sound effect played by a sprite.
    SoundEffect(String),
    /// One selectable sound in a sound effect.
    Sound(String),
    /// An audio path relative to the declaring script.
    AudioFile(String),
}

pub(super) const LINKED_KINDS: [&str; 5] = [
    "sprite",
    "sound_effect",
    "sound",
    "model_entity",
    "model_mesh",
];

// A body edit in a script file need not rebuild the asset graph. Use the
// actual declarations so augmented files and inline definitions count too.
#[salsa::tracked(returns(ref))]
pub(super) fn asset_files(db: &dyn Database, project: Project) -> Vec<File> {
    let rules = project.rules(db);
    project
        .files(db)
        .iter()
        .copied()
        .filter(|&file| {
            file_definitions(db, project, file)
                .definitions
                .index
                .keys()
                .any(|kind| {
                    LINKED_KINDS.contains(&kind.as_str()) || is_asset_kind(&rules.kinds[kind])
                })
        })
        .collect()
}

/// Extract this project's assets with the same path, key and ID rules as other definitions.
#[salsa::tracked(returns(ref))]
pub fn asset_definitions(db: &dyn Database, project: Project) -> Assets {
    let mut assets = Assets::new();
    let rules = project.rules(db);
    for &file in asset_files(db, project) {
        for (kind, ids) in &file_definitions(db, project, file).definitions.index {
            if !is_asset_kind(&rules.kinds[kind]) {
                continue;
            }

            let path = declaration_path(db, project, file, &rules.kinds[kind]);
            let declarations = assets.entry(kind.clone()).or_default();
            for (id, items) in ids {
                declarations
                    .entry(id.clone())
                    .or_default()
                    .extend(items.iter().map(|item| AssetDefinition {
                        path: path.clone(),
                        subtypes: item.subtypes.clone(),
                        relationships: relationships(kind, item),
                    }));
            }
        }
    }
    assets
}

pub(super) fn declaration_path(
    db: &dyn Database,
    project: Project,
    file: File,
    kind: &RegistryKind,
) -> String {
    let source = file.path(db);
    // Inline definitions belong to the calling file. For augmented
    // sources, use the generated game path, never the author's absolute path.
    let path = if crate::engine::is_augmented(source)
        && let Some(name) = super::modules::output_name(db, project, file)
    {
        super::output_path(kind, name).expect("asset kinds have a path")
    } else {
        source.to_owned()
    };
    path.to_string_lossy().replace('\\', "/")
}

fn relationships(kind: &str, item: &Item) -> Vec<AssetReference> {
    let mut references = Vec::new();
    visit_references(kind, item, |reference, _| references.push(reference));
    references
}

pub(super) fn visit_references(
    kind: &str,
    item: &Item,
    mut record: impl FnMut(AssetReference, std::ops::Range<usize>),
) {
    if let Some(body) = Entry::cast(item.syntax())
        .and_then(|entry| entry.value())
        .and_then(plain::block)
    {
        collect(kind, body, &mut record);
    }
}

fn collect(
    context: &str,
    body: Block,
    record: &mut impl FnMut(AssetReference, std::ops::Range<usize>),
) {
    use AssetReference::*;
    for field in body.entries() {
        let (Some(key), Some(value)) = (field.key(), field.value()) else {
            continue;
        };
        let key = plain::text(key.syntax()).to_ascii_lowercase();
        let target = match (context, key.as_str()) {
            ("sprite", "texturefile" | "texturefile1" | "texturefile2") => SpriteTexture,
            ("sprite", "parent") => ParentSprite,
            ("sprite", "sprite_sheet_sprite_type") => SpriteSheet,
            ("model_entity", "pdxmesh") => Mesh,
            ("sprite", "clicksound") => SoundEffect,
            ("model_mesh", "file") => MeshFile,
            (
                "meshsettings",
                "texture_diffuse" | "texture_normal" | "texture_specular" | "texture_wpo",
            ) => MeshTexture,
            ("sounds" | "weighted_sound", "sound") => Sound,
            ("sound", "file") => AudioFile,
            ("model_mesh", "meshsettings")
            | ("sound_effect", "sounds")
            | ("sounds", "weighted_sound") => {
                if let Some(block) = plain::block(value) {
                    collect(&key, block, record);
                }
                continue;
            }
            _ => continue,
        };
        if let Value::Scalar(scalar) = value {
            let node = scalar.syntax();
            let raw = node.to_string();
            let value = raw.trim_matches('"');
            let reference = target(value.into());
            // Stellaris 4.6.2 accepts pdxmesh = "" on entities without a mesh.
            if matches!(&reference, Mesh(name) if name.is_empty()) {
                continue;
            }
            let start = usize::from(node.text_range().start()) + usize::from(raw.starts_with('"'));
            record(reference, start..start + value.len());
        }
    }
}
