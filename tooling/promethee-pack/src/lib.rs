// SPDX-License-Identifier: MIT
//! Empaquetage de contenu au format neutre de Prométhée.
//!
//! Version 0 : un modèle glTF binaire (`.glb`) autonome devient un paquet
//! `<sortie>/<type>s/<nom>/` contenant `model.glb` et `manifest.json`
//! (empreintes SHA-256, tailles). Le glTF est validé avant d'être accepté :
//! tout doit être embarqué, rien ne doit pointer vers un fichier ou une URL.
//!
//! À venir : textures converties en KTX2, matériaux et scène en schémas
//! maison, données des `extras` (points d'apparition, zones, collision).

use std::fmt;
use std::path::{Path, PathBuf};

use client_assets::{AssetKind, ContentHash, Entry, FORMAT_VERSION, Manifest, Origin, Side};

/// Nom du fichier du modèle dans le paquet.
pub const MODEL_FILE: &str = "model.glb";
/// Nom du manifeste dans le paquet.
pub const MANIFEST_FILE: &str = "manifest.json";

/// Type de paquet ; il détermine le sous-dossier de `resources/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageKind {
    Hero,
    Map,
}

impl PackageKind {
    /// Sous-dossier de `resources/` (`heroes`, `maps`).
    pub fn directory(self) -> &'static str {
        match self {
            Self::Hero => "heroes",
            Self::Map => "maps",
        }
    }
}

impl std::str::FromStr for PackageKind {
    type Err = PackError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "hero" => Ok(Self::Hero),
            "map" => Ok(Self::Map),
            other => Err(PackError::UnknownKind(other.to_owned())),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PackError {
    #[error("type de paquet « {0} » inconnu (hero ou map)")]
    UnknownKind(String),
    #[error(
        "nom de paquet « {0} » invalide : minuscules ASCII, chiffres, `_` et `-`, 64 caractères au plus"
    )]
    InvalidName(String),
    #[error("ce n'est pas un glTF binaire (.glb)")]
    NotGlb,
    #[error("glTF illisible : {0}")]
    Gltf(#[from] gltf::Error),
    #[error("le glTF ne contient aucun maillage")]
    NoMesh,
    #[error("le buffer {0} pointe vers un fichier externe : tout doit être embarqué dans le .glb")]
    ExternalBuffer(usize),
    #[error("l'image {0} pointe vers un fichier externe : tout doit être embarqué dans le .glb")]
    ExternalImage(usize),
    #[error("manifeste invalide : {0}")]
    Manifest(#[from] client_assets::ManifestError),
    #[error("{path} : {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// Ce que contient le modèle, pour le journal de l'outil.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub meshes: usize,
    pub primitives: usize,
    pub vertices: usize,
    pub materials: usize,
    pub images: usize,
    pub skins: usize,
    pub joints: usize,
    pub animations: Vec<String>,
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} maillage(s), {} primitive(s), {} sommets, {} matériau(x), {} image(s), \
             {} squelette(s) ({} os), animations : {}",
            self.meshes,
            self.primitives,
            self.vertices,
            self.materials,
            self.images,
            self.skins,
            self.joints,
            if self.animations.is_empty() {
                "aucune".to_owned()
            } else {
                self.animations.join(", ")
            }
        )
    }
}

/// Paquet prêt à écrire.
#[derive(Debug)]
pub struct Package {
    pub kind: PackageKind,
    pub name: String,
    pub manifest: Manifest,
    pub summary: Summary,
    model: Vec<u8>,
    /// Autres fichiers du paquet (chemin relatif, octets).
    extra: Vec<(String, Vec<u8>)>,
}

/// Valide un `.glb` et prépare le paquet correspondant.
pub fn pack_glb(kind: PackageKind, name: &str, glb: Vec<u8>) -> Result<Package, PackError> {
    if !is_valid_name(name) {
        return Err(PackError::InvalidName(name.to_owned()));
    }
    let summary = inspect_glb(&glb)?;
    let manifest = Manifest {
        format_version: FORMAT_VERSION,
        name: format!("{}/{name}", kind.directory()),
        origin: Origin {
            converter: Some(format!("promethee-pack {}", env!("CARGO_PKG_VERSION"))),
            source_build: None,
        },
        entries: vec![Entry {
            path: MODEL_FILE.to_owned(),
            kind: AssetKind::Gltf,
            side: Side::Client,
            size: glb.len() as u64,
            sha256: ContentHash::of(&glb),
        }],
    };
    manifest.validate()?;
    Ok(Package {
        kind,
        name: name.to_owned(),
        manifest,
        summary,
        model: glb,
        extra: Vec::new(),
    })
}

impl Package {
    /// Ajoute un fichier au paquet (par exemple la collision d'une carte).
    pub fn add_file(
        &mut self,
        path: &str,
        kind: AssetKind,
        side: Side,
        bytes: Vec<u8>,
    ) -> Result<(), PackError> {
        self.manifest.entries.push(Entry {
            path: path.to_owned(),
            kind,
            side,
            size: bytes.len() as u64,
            sha256: ContentHash::of(&bytes),
        });
        if let Err(error) = self.manifest.validate() {
            self.manifest.entries.pop();
            return Err(error.into());
        }
        self.extra.push((path.to_owned(), bytes));
        Ok(())
    }

    /// Dossier du paquet sous `resources`.
    pub fn directory(&self, resources: &Path) -> PathBuf {
        resources.join(self.kind.directory()).join(&self.name)
    }

    /// Écrit le paquet sous `resources/<type>s/<nom>/`, en remplaçant
    /// l'éventuelle version précédente de ses fichiers.
    pub fn write(&self, resources: &Path) -> Result<PathBuf, PackError> {
        let dir = self.directory(resources);
        let io = |path: &Path| {
            let path = path.to_owned();
            move |source| PackError::Io { path, source }
        };
        std::fs::create_dir_all(&dir).map_err(io(&dir))?;
        let model = dir.join(MODEL_FILE);
        std::fs::write(&model, &self.model).map_err(io(&model))?;
        for (path, bytes) in &self.extra {
            let file = dir.join(path);
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent).map_err(io(parent))?;
            }
            std::fs::write(&file, bytes).map_err(io(&file))?;
        }
        let manifest = dir.join(MANIFEST_FILE);
        let json = serde_json::to_string_pretty(&self.manifest).expect("manifeste sérialisable");
        std::fs::write(&manifest, json + "\n").map_err(io(&manifest))?;
        Ok(dir)
    }
}

/// Même règle que les chemins de paquet, sur un seul segment plus strict.
fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// Vérifie qu'un `.glb` est autonome et résume son contenu.
pub fn inspect_glb(glb: &[u8]) -> Result<Summary, PackError> {
    if !glb.starts_with(b"glTF") {
        return Err(PackError::NotGlb);
    }
    let gltf = gltf::Gltf::from_slice(glb)?;
    let document = &gltf.document;

    for buffer in document.buffers() {
        if matches!(buffer.source(), gltf::buffer::Source::Uri(_)) {
            return Err(PackError::ExternalBuffer(buffer.index()));
        }
    }
    for image in document.images() {
        if matches!(image.source(), gltf::image::Source::Uri { .. }) {
            return Err(PackError::ExternalImage(image.index()));
        }
    }

    let mut summary = Summary {
        meshes: document.meshes().len(),
        materials: document.materials().len(),
        images: document.images().len(),
        skins: document.skins().len(),
        joints: document.skins().map(|skin| skin.joints().len()).sum(),
        animations: document
            .animations()
            .map(|animation| {
                animation
                    .name()
                    .map_or_else(|| format!("#{}", animation.index()), str::to_owned)
            })
            .collect(),
        ..Summary::default()
    };
    for mesh in document.meshes() {
        for primitive in mesh.primitives() {
            summary.primitives += 1;
            if let Some(positions) = primitive.get(&gltf::Semantic::Positions) {
                summary.vertices += positions.count();
            }
        }
    }
    if summary.meshes == 0 {
        return Err(PackError::NoMesh);
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANNEQUIN: &[u8] = include_bytes!("../../../assets/test/mannequin/mannequin.glb");

    #[test]
    fn mannequin_is_a_complete_self_contained_model() {
        let summary = inspect_glb(MANNEQUIN).unwrap();
        assert_eq!(summary.meshes, 1);
        assert_eq!(summary.primitives, 2);
        assert_eq!(summary.materials, 2);
        assert_eq!(summary.images, 1);
        assert_eq!(summary.skins, 1);
        assert_eq!(summary.joints, 15);
        assert_eq!(summary.animations, ["walk"]);
        assert!(summary.vertices > 1000);
    }

    #[test]
    fn packed_mannequin_round_trips_through_the_client_reader() {
        let package = pack_glb(PackageKind::Hero, "mannequin", MANNEQUIN.to_vec()).unwrap();
        let dir = std::env::temp_dir().join(format!("promethee-pack-{}", std::process::id()));
        let written = package.write(&dir).unwrap();
        assert_eq!(written, dir.join("heroes").join("mannequin"));

        let text = std::fs::read_to_string(written.join(MANIFEST_FILE)).unwrap();
        let manifest = Manifest::from_json(&text).unwrap();
        assert_eq!(manifest.name, "heroes/mannequin");
        let model = std::fs::read(written.join(MODEL_FILE)).unwrap();
        manifest.entries[0].verify(&model).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_bad_names_kinds_and_inputs() {
        for name in ["", "Mannequin", "../evil", "a/b", "é"] {
            assert!(matches!(
                pack_glb(PackageKind::Hero, name, MANNEQUIN.to_vec()),
                Err(PackError::InvalidName(_))
            ));
        }
        assert!("skin".parse::<PackageKind>().is_err());
        assert!(matches!(inspect_glb(b"{}"), Err(PackError::NotGlb)));
    }

    #[test]
    fn rejects_models_with_external_files() {
        // glTF binaire minimal dont le buffer pointe vers un fichier externe.
        let json =
            br#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":4,"uri":"data.bin"}]}  "#;
        let mut glb = Vec::new();
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&(12 + 8 + json.len() as u32).to_le_bytes());
        glb.extend_from_slice(&(json.len() as u32).to_le_bytes());
        glb.extend_from_slice(b"JSON");
        glb.extend_from_slice(json);
        assert!(matches!(
            inspect_glb(&glb),
            Err(PackError::ExternalBuffer(0))
        ));
    }
}
