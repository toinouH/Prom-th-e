// SPDX-License-Identifier: MIT
//! Lecture des cartes `.owmap` 2.x écrites par DataTool (`extract-maps`).
//!
//! Spécification dans `FORMATS.md`, établie d'après le code d'écriture de
//! DataTool (`DataTool/SaveLogic/Map.cs`, OWLib, MIT). Seuls les placements de
//! modèles sont lus : groupes d'objets et « détails » (modèles isolés,
//! modèles placés) et entités (`.owentity`, gardées à part : l'importeur
//! les remplace par leur modèle). Les lumières, sons et effets qui suivent
//! sont ignorés.
//!
//! Les positions, échelles et rotations sont dans le repère natif du jeu,
//! le même que celui des sommets d'un `.owmdl` une fois relus par
//! [`crate::owmdl`] : aucune conversion d'axes n'est nécessaire.

use glam::{Quat, Vec3};

use crate::reader::{ReadResult, Reader};

/// Placements au plus (garde-fou contre un fichier corrompu).
pub const MAX_PLACEMENTS: usize = 500_000;
/// Groupes au plus par objet.
pub const MAX_GROUPS: usize = 10_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Map {
    pub name: String,
    pub placements: Vec<Placement>,
    /// Entités (`.owentity`) placées : `model` est le chemin de l'entité.
    /// L'importeur les remplace par le modèle de l'entité s'il en a un.
    pub entities: Vec<Placement>,
    /// Entités qui n'ont pas pu être placées (sans modèle, illisibles).
    pub skipped_entities: usize,
    /// Nombre de lumières annoncé (ignorées).
    pub lights: u32,
}

/// Un modèle placé dans la carte.
#[derive(Clone, Debug, PartialEq)]
pub struct Placement {
    /// Chemin du `.owmdl`, relatif au `.owmap`, avec des `/`.
    pub model: String,
    /// Chemin du `.owmat` (« model look »), relatif lui aussi ; non lu.
    pub material: String,
    pub translation: Vec3,
    pub scale: Vec3,
    pub rotation: Quat,
}

#[derive(Debug, thiserror::Error)]
pub enum OwmapError {
    #[error("version .owmap {major}.{minor} non prise en charge (2.x attendue)")]
    Version { major: u16, minor: u16 },
    #[error(transparent)]
    Read(#[from] crate::ReadError),
}

/// Chemin DataTool (`\` sous Windows) vers un chemin relatif avec des `/`.
pub fn normalize_path(path: &str) -> String {
    path.replace('\\', "/")
}

pub fn read(data: &[u8]) -> Result<Map, OwmapError> {
    let mut r = Reader::new(data);
    let major = r.u16()?;
    let minor = r.u16()?;
    if major != 2 {
        return Err(OwmapError::Version { major, minor });
    }
    let name = r.string()?;
    let objects = r.u32()? as usize;
    let details = r.u32()? as usize;
    let lights = r.u32()?;
    if objects > MAX_PLACEMENTS || details > MAX_PLACEMENTS {
        return Err(r.error::<()>("trop d'objets").unwrap_err().into());
    }

    let mut placements = Vec::new();
    for _ in 0..objects {
        let model = normalize_path(&r.string()?);
        let groups = r.u32()? as usize;
        if groups > MAX_GROUPS {
            return Err(r.error::<()>("trop de groupes").unwrap_err().into());
        }
        for _ in 0..groups {
            let material = normalize_path(&r.string()?);
            let entries = r.count_i32("nombre de placements d'un groupe")?;
            if placements.len() + entries > MAX_PLACEMENTS {
                return Err(r.error::<()>("trop de placements").unwrap_err().into());
            }
            r.ensure(entries, 40, "placements")?;
            for _ in 0..entries {
                placements.push(read_transform(&mut r, model.clone(), material.clone())?);
            }
        }
    }

    let mut entities = Vec::new();
    for _ in 0..details {
        let model = normalize_path(&r.string()?);
        let material = normalize_path(&r.string()?);
        let placement = read_transform(&mut r, model, material)?;
        if placement.model.to_ascii_lowercase().ends_with(".owmdl") {
            if placements.len() >= MAX_PLACEMENTS {
                return Err(r.error::<()>("trop de placements").unwrap_err().into());
            }
            placements.push(placement);
        } else if placement.model.to_ascii_lowercase().ends_with(".owentity") {
            if entities.len() >= MAX_PLACEMENTS {
                return Err(r.error::<()>("trop d'entités").unwrap_err().into());
            }
            entities.push(placement);
        }
    }
    // Lumières, sons, effets : ignorés pour l'instant.
    Ok(Map {
        name,
        placements,
        entities,
        skipped_entities: 0,
        lights,
    })
}

fn read_transform(r: &mut Reader<'_>, model: String, material: String) -> ReadResult<Placement> {
    let translation = r.vec3()?;
    let scale = r.vec3()?;
    let rotation = r.quat()?;
    if !(translation.is_finite() && scale.is_finite() && rotation.is_finite()) {
        return r.error("transformation non finie");
    }
    Ok(Placement {
        model,
        material,
        translation,
        scale,
        rotation,
    })
}

/// Écriture d'un `.owmap` minimal, comme DataTool, pour les tests.
#[cfg(test)]
pub(crate) mod writer {
    use super::*;

    pub fn string(out: &mut Vec<u8>, text: &str) {
        let mut length = text.len();
        loop {
            let byte = (length & 0x7f) as u8;
            length >>= 7;
            if length == 0 {
                out.push(byte);
                break;
            }
            out.push(byte | 0x80);
        }
        out.extend_from_slice(text.as_bytes());
    }

    fn transform(out: &mut Vec<u8>, p: &Placement) {
        for v in p.translation.to_array().iter().chain(&p.scale.to_array()) {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for v in p.rotation.to_array() {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }

    /// `objects` : un groupe par placement ; `details` : placés un par un.
    pub fn write(name: &str, objects: &[Placement], details: &[Placement]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        string(&mut out, name);
        out.extend_from_slice(&(objects.len() as u32).to_le_bytes());
        out.extend_from_slice(&(details.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // lumières
        for p in objects {
            string(&mut out, &p.model.replace('/', "\\"));
            out.extend_from_slice(&1u32.to_le_bytes());
            string(&mut out, &p.material);
            out.extend_from_slice(&1i32.to_le_bytes());
            transform(&mut out, p);
        }
        for p in details {
            string(&mut out, &p.model.replace('/', "\\"));
            string(&mut out, &p.material);
            transform(&mut out, p);
        }
        // Une section de sons vide, comme DataTool (ignorée à la lecture).
        out.extend_from_slice(&0u32.to_le_bytes());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placement(model: &str, x: f32) -> Placement {
        Placement {
            model: model.into(),
            material: "Models/a/ModelLooks/1.owmat".into(),
            translation: Vec3::new(x, 0.0, 2.0),
            scale: Vec3::ONE,
            rotation: Quat::from_rotation_y(0.5),
        }
    }

    #[test]
    fn reads_objects_details_and_entities() {
        let data = writer::write(
            "Practice Range",
            &[
                placement("Models/a/a.owmdl", 1.0),
                placement("Models/a/a.owmdl", 2.0),
            ],
            &[
                placement("Models/b/b.owmdl", 3.0),
                placement("Entities/door/door.owentity", 4.0),
            ],
        );
        let map = read(&data).unwrap();
        assert_eq!(map.name, "Practice Range");
        assert_eq!(map.placements.len(), 3);
        assert_eq!(
            map.placements[2].model, "Models/b/b.owmdl",
            "chemins normalisés"
        );
        assert_eq!(map.placements[1].translation.x, 2.0);
        assert_eq!(map.entities.len(), 1);
        assert_eq!(map.entities[0].model, "Entities/door/door.owentity");
    }

    #[test]
    fn rejects_other_versions_and_truncation() {
        let mut data = writer::write("x", &[placement("Models/a/a.owmdl", 0.0)], &[]);
        assert!(read(&data[..data.len() - 30]).is_err());
        data[0] = 3;
        assert!(matches!(
            read(&data),
            Err(OwmapError::Version { major: 3, .. })
        ));
    }
}
