// SPDX-License-Identifier: MIT
//! Lecture des cartes `.owmap` 2.x écrites par DataTool (`extract-maps`).
//!
//! Spécification dans `FORMATS.md`, établie d'après le code d'écriture de
//! DataTool (`DataTool/SaveLogic/Map.cs`, OWLib, MIT). Seuls les placements de
//! modèles sont lus : groupes d'objets et « détails » (modèles isolés,
//! modèles placés) et entités (`.owentity`, gardées à part : l'importeur
//! les remplace par leur modèle), puis les lumières (extension 1.1). Les
//! sons et effets qui suivent sont ignorés.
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
    /// Lumières placées (extension 1.1 du format).
    pub lights: Vec<Light>,
}

/// Genre d'une lumière (`teLIGHTTYPE` d'OWLib).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightKind {
    /// Ponctuelle.
    Point,
    /// « Frustum » : projetée, avec une texture de projection le plus souvent.
    Frustum,
    /// Autre valeur, gardée telle quelle.
    Other(u32),
}

/// Une lumière placée, telle que DataTool l'écrit. Les unités ne sont pas
/// connues : l'intensité est notée « GUESS » par OWLib, la couleur dépasse 1.
#[derive(Clone, Debug, PartialEq)]
pub struct Light {
    pub translation: Vec3,
    pub rotation: Quat,
    pub kind: LightKind,
    /// Angle du cône en degrés ; -1 pour une lumière sans cône.
    pub fov: f32,
    /// Couleur linéaire, au-delà de 1 possible.
    pub color: Vec3,
    pub intensity: f32,
    /// GUID des textures de projection (0 : aucune).
    pub projections: [u64; 2],
}

/// Octets d'une lumière dans le fichier.
const LIGHT_SIZE: usize = 68;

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
    let light_count = r.u32()? as usize;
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
    // Lumières (extension 1.1), puis sons et effets, ignorés.
    let mut lights = Vec::new();
    if minor >= 1 && light_count > 0 {
        if light_count > MAX_PLACEMENTS {
            return Err(r.error::<()>("trop de lumières").unwrap_err().into());
        }
        r.ensure(light_count, LIGHT_SIZE, "lumières")?;
        for _ in 0..light_count {
            lights.push(read_light(&mut r)?);
        }
    }
    Ok(Map {
        name,
        placements,
        entities,
        skipped_entities: 0,
        lights,
    })
}

fn read_light(r: &mut Reader<'_>) -> ReadResult<Light> {
    let translation = r.vec3()?;
    let rotation = r.quat()?;
    let kind = match r.u32()? {
        0 => LightKind::Point,
        1 => LightKind::Frustum,
        other => LightKind::Other(other),
    };
    let fov = r.f32()?;
    let color = r.vec3()?;
    let intensity = r.f32()?;
    let projections = [r.u64()?, r.u64()?];
    if !(translation.is_finite() && rotation.is_finite() && color.is_finite())
        || !fov.is_finite()
        || !intensity.is_finite()
    {
        return r.error("lumière non finie");
    }
    Ok(Light {
        translation,
        rotation,
        kind,
        fov,
        color,
        intensity,
        projections,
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
        write_with_lights(name, objects, details, &[])
    }

    /// Comme [`write`], avec des lumières (dans l'ordre de DataTool).
    pub fn write_with_lights(
        name: &str,
        objects: &[Placement],
        details: &[Placement],
        lights: &[Light],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        string(&mut out, name);
        out.extend_from_slice(&(objects.len() as u32).to_le_bytes());
        out.extend_from_slice(&(details.len() as u32).to_le_bytes());
        out.extend_from_slice(&(lights.len() as u32).to_le_bytes());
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
        for light in lights {
            let floats = light
                .translation
                .to_array()
                .into_iter()
                .chain(light.rotation.to_array());
            for v in floats {
                out.extend_from_slice(&v.to_le_bytes());
            }
            let kind = match light.kind {
                LightKind::Point => 0,
                LightKind::Frustum => 1,
                LightKind::Other(other) => other,
            };
            out.extend_from_slice(&kind.to_le_bytes());
            out.extend_from_slice(&light.fov.to_le_bytes());
            for v in light.color.to_array() {
                out.extend_from_slice(&v.to_le_bytes());
            }
            out.extend_from_slice(&light.intensity.to_le_bytes());
            for guid in light.projections {
                out.extend_from_slice(&guid.to_le_bytes());
            }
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

    #[test]
    fn reads_lights_after_the_placements() {
        let spot = Light {
            translation: Vec3::new(1.0, 2.0, 3.0),
            rotation: Quat::from_rotation_x(0.3),
            kind: LightKind::Frustum,
            fov: 45.0,
            color: Vec3::new(9.0, 8.4, 7.5),
            intensity: 0.46,
            projections: [0x0C00_0000_0000_176F, 0],
        };
        let point = Light {
            kind: LightKind::Point,
            fov: -1.0,
            projections: [0, 0],
            ..spot.clone()
        };
        let data = writer::write_with_lights(
            "x",
            &[placement("Models/a/a.owmdl", 0.0)],
            &[placement("Models/b/b.owmdl", 1.0)],
            &[spot.clone(), point.clone()],
        );
        let map = read(&data).unwrap();
        assert_eq!(map.placements.len(), 2);
        assert_eq!(map.lights, vec![spot, point]);
        // Lumières tronquées : erreur, pas de lumière inventée.
        let cut = data.len() - 4 - 10;
        assert!(read(&data[..cut]).is_err());
    }
}
