// SPDX-License-Identifier: MIT
//! Format neutre des paquets d'assets.
//!
//! Un paquet = un manifeste JSON + des fichiers adressés par leur SHA-256.
//! Le même format sert au contenu converti depuis l'installation du joueur,
//! aux maps communautaires et au contenu envoyé par le serveur. Le client ne
//! lit jamais de fichiers Overwatch directement.
//!
//! Un manifeste venant du réseau n'est pas digne de confiance : chemins,
//! tailles et hash sont vérifiés avant tout usage.

pub mod fx;
pub mod library;
pub mod model;
pub mod rig;
pub mod skeleton;
pub mod sounds;
pub mod texture;

use std::collections::HashSet;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

/// Index de shader du jeu, écrit en hexadécimal (`0x…`) ou en décimal.
pub fn shader_index(text: &str) -> Option<u32> {
    let digits = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"));
    digits
        .map_or_else(|| text.parse(), |hex| u32::from_str_radix(hex, 16))
        .ok()
}

/// Version du format de manifeste que ce client sait lire.
pub const FORMAT_VERSION: u32 = 1;

/// Taille maximale d'un fichier de paquet (512 Mio).
pub const MAX_ENTRY_SIZE: u64 = 512 * 1024 * 1024;

/// Manifeste d'un paquet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format_version: u32,
    /// Identifiant du paquet, ex. `community/my_map`.
    pub name: String,
    #[serde(default)]
    pub origin: Origin,
    pub entries: Vec<Entry>,
}

/// D'où vient le paquet, pour la traçabilité et la reconversion.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    /// Outil et version qui ont produit le paquet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converter: Option<String>,
    /// Build d'origine pour du contenu converti, ex. `1.74.0.0.104319`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_build: Option<String>,
}

/// Partie du paquet à laquelle appartient un fichier.
/// Seule la partie client est envoyée aux joueurs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Client,
    Server,
}

/// Nature d'un fichier du paquet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    /// Maillages, squelettes, animations (glTF 2.0 binaire).
    Gltf,
    /// Textures compressées GPU.
    Ktx2,
    /// Texture DDS seule (effets d'un héros).
    Dds,
    /// Matériau : shader Slang, paramètres, textures.
    Material,
    /// Scène de map : instances, lightmaps, sondes, zones.
    Scene,
    Collision,
    Navigation,
    /// Enregistrement Ogg Vorbis.
    Audio,
    /// Table d'événements sonores.
    AudioEvents,
    /// Référence à un graphe statescript.
    StateScript,
    /// Réglages des capacités d'un héros (`abilities.json`).
    Abilities,
}

/// Un fichier du paquet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// Chemin relatif dans le paquet, séparé par `/`.
    pub path: String,
    pub kind: AssetKind,
    pub side: Side,
    pub size: u64,
    pub sha256: ContentHash,
}

/// Empreinte SHA-256 d'un fichier, sérialisée en hexadécimal minuscule.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ContentHash(pub [u8; 32]);

impl ContentHash {
    pub fn of(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }

    pub fn to_hex(&self) -> String {
        self.0.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    pub fn from_hex(hex: &str) -> Option<Self> {
        if hex.len() != 64
            || !hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return None;
        }
        let mut bytes = [0u8; 32];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).ok()?;
        }
        Some(Self(bytes))
    }
}

impl fmt::Debug for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ContentHash({})", self.to_hex())
    }
}

impl Serialize for ContentHash {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for ContentHash {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let hex = String::deserialize(deserializer)?;
        Self::from_hex(&hex)
            .ok_or_else(|| serde::de::Error::custom("SHA-256 hexadécimal minuscule attendu"))
    }
}

/// Erreur de lecture ou de validation d'un manifeste.
#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    #[error("manifeste illisible : {0}")]
    Json(#[from] serde_json::Error),
    #[error(
        "version de format {found} non prise en charge (ce client lit la version {FORMAT_VERSION})"
    )]
    UnsupportedVersion { found: u32 },
    #[error("chemin refusé : « {0} »")]
    UnsafePath(String),
    #[error("chemin en double : « {0} »")]
    DuplicatePath(String),
    #[error("« {path} » dépasse la taille maximale ({size} octets)")]
    TooLarge { path: String, size: u64 },
}

/// Erreur de vérification d'un fichier reçu.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum VerifyError {
    #[error("« {path} » : {actual} octets reçus, {expected} attendus")]
    Size {
        path: String,
        expected: u64,
        actual: u64,
    },
    #[error("« {path} » : empreinte SHA-256 différente du manifeste")]
    Hash { path: String },
}

impl Manifest {
    /// Lit et valide un manifeste JSON.
    pub fn from_json(text: &str) -> Result<Self, ManifestError> {
        let manifest: Self = serde_json::from_str(text)?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Vérifie la version, les chemins et les tailles.
    pub fn validate(&self) -> Result<(), ManifestError> {
        if self.format_version != FORMAT_VERSION {
            return Err(ManifestError::UnsupportedVersion {
                found: self.format_version,
            });
        }
        let mut seen = HashSet::new();
        for entry in &self.entries {
            if !is_safe_path(&entry.path) {
                return Err(ManifestError::UnsafePath(entry.path.clone()));
            }
            if !seen.insert(entry.path.as_str()) {
                return Err(ManifestError::DuplicatePath(entry.path.clone()));
            }
            if entry.size > MAX_ENTRY_SIZE {
                return Err(ManifestError::TooLarge {
                    path: entry.path.clone(),
                    size: entry.size,
                });
            }
        }
        Ok(())
    }

    /// Fichiers à envoyer aux joueurs.
    pub fn client_entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .filter(|entry| entry.side == Side::Client)
    }
}

impl Entry {
    /// Vérifie qu'un fichier reçu correspond à son entrée.
    pub fn verify(&self, bytes: &[u8]) -> Result<(), VerifyError> {
        let actual = bytes.len() as u64;
        if actual != self.size {
            return Err(VerifyError::Size {
                path: self.path.clone(),
                expected: self.size,
                actual,
            });
        }
        if ContentHash::of(bytes) != self.sha256 {
            return Err(VerifyError::Hash {
                path: self.path.clone(),
            });
        }
        Ok(())
    }
}

/// Un chemin de paquet est relatif, séparé par `/`, sans `.`, `..`, segment
/// vide, deux-points ni antislash : il ne peut pas sortir du dossier du paquet,
/// sur aucun OS.
pub fn is_safe_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 255
        && path.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && segment
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest_json(path: &str, version: u32) -> String {
        let hash = ContentHash::of(b"hello").to_hex();
        format!(
            r#"{{
                "format_version": {version},
                "name": "community/test_map",
                "origin": {{ "converter": "test 0.1" }},
                "entries": [
                    {{ "path": "{path}", "kind": "gltf", "side": "client", "size": 5, "sha256": "{hash}" }},
                    {{ "path": "collision/map.bin", "kind": "collision", "side": "server", "size": 5, "sha256": "{hash}" }}
                ]
            }}"#
        )
    }

    #[test]
    fn reads_a_valid_manifest() {
        let manifest = Manifest::from_json(&manifest_json("meshes/crate.glb", 1)).unwrap();
        assert_eq!(manifest.entries.len(), 2);
        let client: Vec<_> = manifest.client_entries().map(|e| e.path.as_str()).collect();
        assert_eq!(client, ["meshes/crate.glb"]);
    }

    #[test]
    fn rejects_paths_that_escape_the_package() {
        for path in [
            "../evil.glb",
            "/etc/passwd",
            "a//b",
            "C:/x.glb",
            r"a\\b",
            "a/./b",
            "",
        ] {
            let result = Manifest::from_json(&manifest_json(path, 1));
            assert!(result.is_err(), "« {path} » aurait dû être refusé");
        }
    }

    #[test]
    fn rejects_unknown_versions_and_duplicates() {
        assert!(matches!(
            Manifest::from_json(&manifest_json("a.glb", 2)),
            Err(ManifestError::UnsupportedVersion { found: 2 })
        ));
        let duplicate = manifest_json("collision/map.bin", 1);
        assert!(matches!(
            Manifest::from_json(&duplicate),
            Err(ManifestError::DuplicatePath(_))
        ));
    }

    #[test]
    fn verifies_size_and_hash() {
        let manifest = Manifest::from_json(&manifest_json("a.glb", 1)).unwrap();
        let entry = &manifest.entries[0];
        assert_eq!(entry.verify(b"hello"), Ok(()));
        assert!(matches!(
            entry.verify(b"hell"),
            Err(VerifyError::Size { .. })
        ));
        assert!(matches!(
            entry.verify(b"jello"),
            Err(VerifyError::Hash { .. })
        ));
    }

    #[test]
    fn hash_hex_round_trips() {
        let hash = ContentHash::of(b"promethee");
        assert_eq!(ContentHash::from_hex(&hash.to_hex()), Some(hash));
        assert_eq!(ContentHash::from_hex("ABC"), None);
    }
}
