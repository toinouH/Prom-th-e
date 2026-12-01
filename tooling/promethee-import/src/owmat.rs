// SPDX-License-Identifier: MIT
//! Lecture des matériaux `.owmat` 3.x écrits par DataTool.
//!
//! Un `.owmat` est de l'un de deux types (spécification dans `FORMATS.md`,
//! établie d'après `DataTool/SaveLogic/Model.cs`, OWLib, MIT) :
//!
//! - **model look** : associe chaque identifiant de matériau d'un modèle
//!   (celui que porte chaque maillage du `.owmdl`) à un fichier matériau ;
//! - **matériau** : la liste des textures, chacune avec l'identifiant de son
//!   rôle, plus des paramètres du shader (non lus).
//!
//! DataTool ne nomme pas les rôles. Celui de la couleur de base
//! ([`ROLE_BASE_COLOR`]) a été établi sur un export de la 2.25 : ses textures
//! sont toutes en BC1 ou BC7 sRGB, présentes dans presque tous les matériaux
//! des shaders principaux.

use crate::reader::{ReadResult, Reader};

/// Rôle de la texture de couleur de base (albédo) des shaders principaux.
pub const ROLE_BASE_COLOR: u32 = 0xAD10_F602;

/// Rôles de couleur de base, par ordre de préférence : celui des shaders
/// principaux, puis celui du shader `0x22` (sol et terrain : 1 507 parties de
/// la Practice Range, BC1 ou BC7 sRGB).
pub const BASE_COLOR_ROLES: [u32; 2] = [ROLE_BASE_COLOR, 0x6656_48E9];

/// Entrées au plus dans un `.owmat` (garde-fou).
pub const MAX_ENTRIES: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Owmat {
    Material(Material),
    ModelLook(ModelLook),
}

/// Textures d'un matériau.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Material {
    /// Index du shader du jeu (pour les statistiques).
    pub shader: u32,
    /// (chemin de la texture relatif au `.owmat`, avec des `/` ; rôle)
    pub textures: Vec<(String, u32)>,
}

impl Material {
    /// Texture de couleur de base, si le matériau en a une.
    pub fn base_color(&self) -> Option<&str> {
        BASE_COLOR_ROLES.iter().find_map(|wanted| {
            self.textures
                .iter()
                .find(|(_, role)| role == wanted)
                .map(|(path, _)| path.as_str())
        })
    }
}

/// Identifiant de matériau d'un modèle → chemin du matériau (relatif au look).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelLook {
    pub materials: Vec<(u64, String)>,
}

#[derive(Debug, thiserror::Error)]
pub enum OwmatError {
    #[error("version .owmat {major}.{minor} non prise en charge (3.x attendue)")]
    Version { major: u16, minor: u16 },
    #[error("type .owmat {0} inconnu")]
    Kind(u32),
    #[error(transparent)]
    Read(#[from] crate::ReadError),
}

pub fn read(data: &[u8]) -> Result<Owmat, OwmatError> {
    let mut r = Reader::new(data);
    let major = r.u16()?;
    let minor = r.u16()?;
    if major != 3 {
        return Err(OwmatError::Version { major, minor });
    }
    match r.u32()? {
        0 => {
            let textures = count(&mut r, "textures")?;
            let _static_inputs = count(&mut r, "paramètres")?;
            let shader = r.u32()?;
            let mut material = Material {
                shader,
                textures: Vec::with_capacity(textures),
            };
            for _ in 0..textures {
                let path = crate::owmap::normalize_path(&r.string()?);
                let role = r.u32()?;
                material.textures.push((path, role));
            }
            // Les paramètres du shader suivent : pas encore lus.
            Ok(Owmat::Material(material))
        }
        1 => {
            let entries = count(&mut r, "matériaux")?;
            let mut look = ModelLook::default();
            for _ in 0..entries {
                let key = r.u64()?;
                let path = crate::owmap::normalize_path(&r.string()?);
                look.materials.push((key, path));
            }
            Ok(Owmat::ModelLook(look))
        }
        kind => Err(OwmatError::Kind(kind)),
    }
}

fn count(r: &mut Reader<'_>, what: &str) -> ReadResult<usize> {
    let value = r.u64()?;
    match usize::try_from(value) {
        Ok(value) if value <= MAX_ENTRIES => Ok(value),
        _ => r.error(format!("{what} : {value} entrées, trop pour un .owmat")),
    }
}

/// Chemin `relative` (avec des `/`) vu depuis le dossier `from` (relatif à la
/// racine de l'export), normalisé. `None` s'il sort de la racine.
pub fn join(from: &str, relative: &str) -> Option<String> {
    let mut parts: Vec<&str> = from.split('/').filter(|p| !p.is_empty()).collect();
    for part in relative.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Dossier d'un chemin relatif (`a/b/c.owmat` → `a/b`).
pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// Écriture de `.owmat` comme DataTool, pour les tests.
#[cfg(test)]
pub(crate) mod writer {
    use crate::owmap::writer::string;

    pub fn material(shader: u32, textures: &[(&str, u32)]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&3u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(textures.len() as u64).to_le_bytes());
        out.extend_from_slice(&1u64.to_le_bytes()); // un paramètre
        out.extend_from_slice(&shader.to_le_bytes());
        for (path, role) in textures {
            string(&mut out, &path.replace('/', "\\"));
            out.extend_from_slice(&role.to_le_bytes());
        }
        out.extend_from_slice(&7u32.to_le_bytes());
        out.extend_from_slice(&4i32.to_le_bytes());
        out.extend_from_slice(&[1, 2, 3, 4]);
        out
    }

    pub fn model_look(materials: &[(u64, &str)]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&3u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&(materials.len() as u64).to_le_bytes());
        for (key, path) in materials {
            out.extend_from_slice(&key.to_le_bytes());
            string(&mut out, &path.replace('/', "\\"));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_material_and_finds_its_base_colour() {
        let data = writer::material(
            0x21,
            &[
                ("../Textures/normal.dds", 0x1696_15AA),
                ("../Textures/color.dds", ROLE_BASE_COLOR),
            ],
        );
        let Owmat::Material(material) = read(&data).unwrap() else {
            panic!("matériau attendu");
        };
        assert_eq!(material.shader, 0x21);
        assert_eq!(material.textures.len(), 2);
        assert_eq!(material.base_color(), Some("../Textures/color.dds"));
    }

    #[test]
    fn falls_back_to_the_terrain_colour_role() {
        let data = writer::material(
            0x22,
            &[
                ("../Textures/n.dds", 0x2185_68E4),
                ("../Textures/c.dds", 0x6656_48E9),
            ],
        );
        let Owmat::Material(material) = read(&data).unwrap() else {
            panic!("matériau attendu");
        };
        assert_eq!(material.base_color(), Some("../Textures/c.dds"));
    }

    #[test]
    fn reads_a_model_look() {
        let data = writer::model_look(&[(0xABCD, "../../Materials/12.owmat")]);
        let Owmat::ModelLook(look) = read(&data).unwrap() else {
            panic!("model look attendu");
        };
        assert_eq!(
            look.materials,
            [(0xABCD, "../../Materials/12.owmat".into())]
        );
    }

    #[test]
    fn rejects_other_versions_and_huge_counts() {
        let mut data = writer::model_look(&[]);
        data[0] = 2;
        assert!(matches!(read(&data), Err(OwmatError::Version { .. })));
        let mut data = writer::model_look(&[]);
        data[8..16].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(matches!(read(&data), Err(OwmatError::Read(_))));
    }

    #[test]
    fn joins_relative_paths_inside_the_export() {
        assert_eq!(
            join("Models/x/ModelLooks", "../../Materials/1.owmat").as_deref(),
            Some("Models/Materials/1.owmat")
        );
        assert_eq!(
            join("Materials", "../Textures/a.dds").as_deref(),
            Some("Textures/a.dds")
        );
        assert_eq!(join("a", "../../b"), None);
        assert_eq!(parent("a/b/c.owmat"), "a/b");
        assert_eq!(parent("c.owmat"), "");
    }
}
