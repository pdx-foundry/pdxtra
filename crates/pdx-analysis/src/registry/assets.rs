use super::{Item, file_definitions, plain};
use crate::{File, Project};
use pdx_rules::RegistryKind;
use pdxscript::script::syntax::{Block, Entry, Value};
use salsa::Database;
#[cfg(feature = "vanilla-cache")]
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Project-relative file names, independent of references to those files.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
pub struct FileInventory {
    paths: BTreeSet<PathBuf>,
    // Only mixed-case paths need an additional key for lookup.
    folded: BTreeSet<String>,
}

impl FileInventory {
    /// Record a game path, accepting either slash as a separator.
    pub fn insert(&mut self, path: &Path) {
        self.insert_native(Path::new(&path.to_string_lossy().replace('\\', "/")));
    }

    /// Record a path from disk without interpreting literal backslashes as separators on Unix.
    pub fn insert_native(&mut self, path: &Path) {
        #[cfg(windows)]
        let normalized = path.to_str().map(|s| s.replace('\\', "/"));
        #[cfg(windows)]
        let path = normalized.as_deref().map_or(path, Path::new);
        if let Some(name) = path.to_str()
            && name.bytes().any(|byte| byte.is_ascii_uppercase())
        {
            self.folded.insert(name.to_ascii_lowercase());
        }
        self.paths.insert(path.to_owned());
    }

    /// Look up a game-relative path using either separator and ignoring ASCII case.
    pub fn contains(&self, path: &str) -> bool {
        let mut key = path.replace('\\', "/").to_ascii_lowercase();
        while key.contains("//") {
            key = key.replace("//", "/");
        }
        self.paths.contains(Path::new(&key)) || self.folded.contains(&key)
    }

    /// Recover the indexed spelling for readers on case-sensitive filesystems.
    pub(super) fn resolve(&self, path: &str) -> Option<&Path> {
        if let Some(exact) = self.paths.get(Path::new(path)) {
            return Some(exact);
        }
        if !self.contains(path) {
            return None;
        }
        let key = Path::new(path).components().collect::<PathBuf>();
        let key = key.to_str()?.replace('\\', "/");
        let mut matches = self.paths().filter(|name| name.eq_ignore_ascii_case(&key));
        let first = matches.next()?;
        matches.next().is_none().then(|| Path::new(first))
    }

    /// Iterate over paths that can be referenced from game script.
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.file_paths().filter_map(Path::to_str)
    }

    /// All file paths, including names that cannot be represented in script text.
    pub fn file_paths(&self) -> impl ExactSizeIterator<Item = &Path> {
        self.paths.iter().map(PathBuf::as_path)
    }
}

pub(super) fn is_image(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, extension)| {
        matches!(
            extension.to_ascii_lowercase().as_str(),
            "dds" | "tga" | "png" | "jpg" | "jpeg" | "bmp" | "gif"
        )
    })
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
        super::output::destination(kind, &name.stem).unwrap_or_else(|| source.to_owned())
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
