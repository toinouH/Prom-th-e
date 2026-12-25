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
//! DataTool ne nomme pas les rôles. Celui de la couleur de base dépend du
//! shader du matériau : voir [`ColorRoles`] et `data/base-color-roles.toml`.

use crate::reader::{ReadResult, Reader};

/// Rôle de la texture de couleur de base (albédo) des shaders principaux.
pub const ROLE_BASE_COLOR: u32 = 0xAD10_F602;

/// Table livrée avec l'outil.
pub const DEFAULT_ROLES: &str = include_str!("../data/base-color-roles.toml");

/// Rôles des textures d'occlusion ambiante : CRC32 de « baseao »
/// (0xC6D17199) et de « ao » (0xE03234D0), noms vérifiés (voir
/// `data/base-color-roles.toml`). Practice Range 2.26 : BC4 de 256 à
/// 1024 px (jeu d'UV : voir [`occlusion_uv_set`]) ; les BC1 sRGB
/// 8 × 8 du même rôle sont des textures de remplissage, écartées.
pub const OCCLUSION_ROLES: [u32; 2] = [0xC6D1_7199, 0xE032_34D0];

/// Rôles des textures de normales (BC5 : X et Y dans le plan de la surface,
/// Z reconstruit) : shaders principaux, puis shader 0x22.
pub const NORMAL_ROLES: [u32; 2] = [0x1696_15AA, 0x2185_68E4];

/// Rôles des textures de surface (BC1 linéaire, nom inconnu) : shaders
/// principaux, puis shader 0x22. Rouge : réflectance jusqu'à 0,5, puis métal ;
/// vert : brillance. Voir FORMATS.md pour ce qui le montre.
pub const SURFACE_ROLES: [u32; 2] = [0x20AF_06CE, 0xB96F_B351];

/// Jeu d'UV que lit une texture d'occlusion : le second pour « baseao »
/// (repli sur le premier s'il manque), le premier pour « ao ».
///
/// Mesuré sur le Practice Range 2.26 : aux coutures d'un maillage (même
/// position, coordonnées différentes), l'occlusion lue doit être la même des
/// deux côtés. Pour « baseao » du shader 0x21, l'écart moyen est de 78 (sur
/// 255) avec le premier jeu, presque le hasard (88), contre 19 avec le second.
pub fn occlusion_uv_set(role: u32) -> u32 {
    u32::from(role == OCCLUSION_ROLES[0])
}

/// Rôle de la couleur de base, par shader : une entrée par shader observé,
/// et un rôle par défaut pour les autres.
#[derive(Clone, Debug, PartialEq)]

pub struct ColorRoles {
    pub default: u32,
    pub by_shader: std::collections::BTreeMap<u32, u32>,
    /// Masque d'opacité par shader : rôle, et format exigé s'il y en a un
    /// (« BC4 »…, comparé au format DDS de la texture).
    /// Masque d'opacité par shader : rôle, et formats acceptés avec le
    /// canal qui porte l'opacité (vide : tout format, canal 0).
    pub masks: std::collections::BTreeMap<u32, (u32, Vec<(String, u8)>)>,
    /// Seconde couche de couleur par shader : rôle de la texture, mêlée à
    /// la couleur de base par l'alpha des couleurs de sommet (1 : couleur de
    /// base, 0 : seconde couche).
    pub layers: std::collections::BTreeMap<u32, u32>,
    /// Rôles de couleur de repli par shader, essayés dans l'ordre après le
    /// rôle principal.
    pub fallbacks: std::collections::BTreeMap<u32, Vec<u32>>,
    /// Shaders dont la couleur doit être une texture sRGB (un rôle qui
    /// porte autre chose selon le matériau est alors sauté).
    pub srgb: std::collections::BTreeSet<u32>,
    /// Shaders qu'on traverse dans le jeu (hologrammes, voiles) : leurs
    /// parties restent affichées mais hors de la collision.
    pub ghosts: std::collections::BTreeSet<u32>,
    /// Opacité des shaders translucides (vitres…), entre 0 et 1.
    pub translucent: std::collections::BTreeMap<u32, f32>,
    /// Shaders en mélange additif (hologrammes, cônes de lumière).
    pub additive: std::collections::BTreeSet<u32>,
    /// Mélange propre à un matériau (index de ressource), prioritaire sur
    /// celui de son shader : opacité, ou `None` pour l'additif.
    pub material_blend: std::collections::BTreeMap<u64, Option<f32>>,
    /// Teinte propre à un matériau : rôle de sa rampe de couleur et abscisse.
    pub material_tint: std::collections::BTreeMap<u64, (u32, f32)>,
    /// Rôle de couleur propre à un matériau.
    pub material_color: std::collections::BTreeMap<u64, u32>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RolesFile {
    default: RoleEntry,
    #[serde(default)]
    shader: Vec<ShaderEntry>,
    #[serde(default)]
    material: Vec<MaterialEntry>,
}

/// Mélange propre à un matériau (`[[material]]`).
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct MaterialEntry {
    material: String,
    translucent: Option<f32>,
    #[serde(default)]
    additive: bool,
    /// Rôle d'une rampe de couleur RGBA16F (256×1) qui teinte le matériau.
    tint_ramp: Option<String>,
    /// Abscisse lue dans la rampe (0–1).
    #[serde(default)]
    tint_at: f32,
    /// Rôle de la texture de couleur, à la place de ceux du shader (sans
    /// exigence sRGB : un dégradé BC4 donne du gris).
    color: Option<String>,
    #[allow(dead_code)]
    source: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RoleEntry {
    role: String,
    #[allow(dead_code, reason = "documentation dans le fichier")]
    source: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ShaderEntry {
    shader: String,
    role: String,
    mask: Option<String>,
    mask_format: Option<String>,
    #[serde(default)]
    mask_formats: Vec<String>,
    layer: Option<String>,
    #[serde(default)]
    fallback: Vec<String>,
    #[serde(default)]
    srgb: bool,
    #[serde(default = "solid")]
    collision: bool,
    translucent: Option<f32>,
    #[serde(default)]
    additive: bool,
    #[allow(dead_code, reason = "documentation dans le fichier")]
    source: Option<String>,
}

/// `0x…` ou décimal.
fn number(text: &str) -> Option<u32> {
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

impl ColorRoles {
    /// Lit une table au format de `data/base-color-roles.toml`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let file: RolesFile = toml::from_str(text).map_err(|e| e.to_string())?;
        let default = number(&file.default.role)
            .ok_or(format!("rôle « {} » illisible", file.default.role))?;
        let mut by_shader = std::collections::BTreeMap::new();
        let mut masks = std::collections::BTreeMap::new();
        let mut layers = std::collections::BTreeMap::new();
        let mut fallbacks = std::collections::BTreeMap::new();
        let mut srgb = std::collections::BTreeSet::new();
        let mut ghosts = std::collections::BTreeSet::new();
        let mut translucent = std::collections::BTreeMap::new();
        let mut additive = std::collections::BTreeSet::new();
        for entry in file.shader {
            let shader =
                number(&entry.shader).ok_or(format!("shader « {} » illisible", entry.shader))?;
            let role = number(&entry.role).ok_or(format!("rôle « {} » illisible", entry.role))?;
            if by_shader.insert(shader, role).is_some() {
                return Err(format!("shader 0x{shader:X} présent deux fois"));
            }
            // Formats acceptés : « BC4 » (canal R) ou « BC1:G ».
            let mut formats: Vec<(String, u8)> = Vec::new();
            for spec in entry.mask_format.iter().chain(&entry.mask_formats) {
                let (format, channel) = spec.split_once(':').unwrap_or((spec, "R"));
                let channel = match channel {
                    "R" => 0,
                    "G" => 1,
                    "B" => 2,
                    "A" => 3,
                    other => return Err(format!("canal « {other} » inconnu (R, G, B ou A)")),
                };
                formats.push((format.to_owned(), channel));
            }
            match entry.mask {
                Some(mask) => {
                    let mask = number(&mask).ok_or(format!("masque « {mask} » illisible"))?;
                    masks.insert(shader, (mask, formats));
                }
                None if !formats.is_empty() => {
                    return Err(format!("shader 0x{shader:X} : format de masque sans mask"));
                }
                None => {}
            }
            if !entry.fallback.is_empty() {
                let list = entry
                    .fallback
                    .iter()
                    .map(|r| number(r).ok_or(format!("rôle de repli « {r} » illisible")))
                    .collect::<Result<Vec<_>, _>>()?;
                fallbacks.insert(shader, list);
            }
            if entry.srgb {
                srgb.insert(shader);
            }
            if !entry.collision {
                ghosts.insert(shader);
            }
            if entry.additive {
                additive.insert(shader);
            }
            if let Some(opacity) = entry.translucent {
                if !(0.0..=1.0).contains(&opacity) {
                    return Err(format!(
                        "shader 0x{shader:X} : opacité {opacity} hors de 0–1"
                    ));
                }
                translucent.insert(shader, opacity);
            }
            if let Some(layer) = entry.layer {
                let layer = number(&layer).ok_or(format!("couche « {layer} » illisible"))?;
                layers.insert(shader, layer);
            }
        }
        let mut material_blend = std::collections::BTreeMap::new();
        let mut material_tint = std::collections::BTreeMap::new();
        let mut material_color = std::collections::BTreeMap::new();
        for entry in file.material {
            let index = u64::from_str_radix(entry.material.trim().trim_start_matches("0x"), 16)
                .map_err(|_| format!("matériau « {} » illisible", entry.material))?;
            if let Some(role) = &entry.tint_ramp {
                let role = number(role).ok_or(format!("rôle « {role} » illisible"))?;
                if !(0.0..=1.0).contains(&entry.tint_at) {
                    return Err(format!("matériau {} : tint_at hors de 0–1", entry.material));
                }
                material_tint.insert(index, (role, entry.tint_at));
            }
            if let Some(role) = &entry.color {
                let role = number(role).ok_or(format!("rôle « {role} » illisible"))?;
                material_color.insert(index, role);
            }
            let blend = match (entry.translucent, entry.additive) {
                (Some(opacity), false) if (0.0..=1.0).contains(&opacity) => Some(opacity),
                (None, true) => None,
                (None, false) if entry.tint_ramp.is_some() || entry.color.is_some() => continue,
                _ => {
                    return Err(format!(
                        "matériau {} : translucent (0–1) ou additive, l'un des deux",
                        entry.material
                    ));
                }
            };
            material_blend.insert(index, blend);
        }
        Ok(Self {
            default,
            by_shader,
            masks,
            layers,
            fallbacks,
            srgb,
            ghosts,
            translucent,
            additive,
            material_blend,
            material_tint,
            material_color,
        })
    }

    /// Table livrée avec l'outil.
    pub fn builtin() -> Self {
        Self::parse(DEFAULT_ROLES).expect("table livrée valide")
    }
}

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

/// Par défaut, les parties d'un shader comptent dans la collision.
fn solid() -> bool {
    true
}

/// Index d'un matériau d'après le nom de son `.owmat`.
fn material_index(material_path: &str) -> Option<u64> {
    material_path
        .rsplit(['/', '\\'])
        .next()
        .and_then(|name| name.split('.').next())
        .and_then(|stem| u64::from_str_radix(stem, 16).ok())
}

impl ColorRoles {
    /// Teinte d'un matériau : rôle de sa rampe de couleur et abscisse lue.
    pub fn tint(&self, material_path: &str) -> Option<(u32, f32)> {
        material_index(material_path).and_then(|i| self.material_tint.get(&i).copied())
    }

    /// Rôle de couleur propre à un matériau, s'il y en a un.
    pub fn color(&self, material_path: &str) -> Option<u32> {
        material_index(material_path).and_then(|i| self.material_color.get(&i).copied())
    }

    /// Mélange d'un matériau (chemin de son `.owmat`) : `Some(Some(o))`
    /// translucide d'opacité `o`, `Some(None)` additif, `None` opaque.
    pub fn blend(&self, material_path: &str, shader: u32) -> Option<Option<f32>> {
        let index = material_index(material_path);
        if let Some(own) = index.and_then(|i| self.material_blend.get(&i)) {
            return Some(*own);
        }
        if self.additive.contains(&shader) {
            return Some(None);
        }
        self.translucent.get(&shader).map(|o| Some(*o))
    }
}

impl Material {
    /// Masque d'opacité selon la table : chemin de la texture et formats
    /// acceptés avec leur canal (à vérifier sur le fichier).
    pub fn opacity<'a>(&'a self, roles: &'a ColorRoles) -> Option<(&'a str, &'a [(String, u8)])> {
        let (wanted, formats) = roles.masks.get(&self.shader)?;
        self.textures
            .iter()
            .find(|(_, role)| role == wanted)
            .map(|(path, _)| (path.as_str(), formats.as_slice()))
    }

    /// Texture d'occlusion ambiante : premier rôle de [`OCCLUSION_ROLES`]
    /// présent. Le format n'est pas vérifié ici.
    /// Rend aussi le jeu d'UV à lire ([`occlusion_uv_set`]).
    pub fn occlusion(&self) -> Option<(&str, u32)> {
        OCCLUSION_ROLES.iter().find_map(|wanted| {
            self.textures
                .iter()
                .find(|(_, role)| role == wanted)
                .map(|(path, role)| (path.as_str(), occlusion_uv_set(*role)))
        })
    }

    /// Texture de normales : premier rôle de [`NORMAL_ROLES`] présent. Le
    /// format n'est pas vérifié ici.
    pub fn normals(&self) -> Option<&str> {
        self.first_of(&NORMAL_ROLES)
    }

    /// Texture de surface : premier rôle de [`SURFACE_ROLES`] présent. Le
    /// format n'est pas vérifié ici.
    pub fn surface(&self) -> Option<&str> {
        self.first_of(&SURFACE_ROLES)
    }

    fn first_of(&self, roles: &[u32]) -> Option<&str> {
        roles.iter().find_map(|wanted| {
            self.textures
                .iter()
                .find(|(_, role)| role == wanted)
                .map(|(path, _)| path.as_str())
        })
    }

    /// Seconde couche de couleur selon la table (chemin de la texture).
    pub fn layer(&self, roles: &ColorRoles) -> Option<&str> {
        let wanted = roles.layers.get(&self.shader)?;
        self.textures
            .iter()
            .find(|(_, role)| role == wanted)
            .map(|(path, _)| path.as_str())
    }

    /// Texture de couleur de base : rôle propre au shader s'il est dans la
    /// table, sinon rôle par défaut.
    pub fn base_color(&self, roles: &ColorRoles) -> Option<&str> {
        self.base_color_candidates(roles).into_iter().next()
    }

    /// Textures de couleur possibles, dans l'ordre : rôle propre au shader,
    /// ses replis, puis le rôle par défaut. Pour un shader `srgb`, l'appelant
    /// garde la première au format sRGB.
    pub fn base_color_candidates(&self, roles: &ColorRoles) -> Vec<&str> {
        let own = roles.by_shader.get(&self.shader).copied();
        let fallbacks = roles
            .fallbacks
            .get(&self.shader)
            .into_iter()
            .flatten()
            .copied();
        own.into_iter()
            .chain(fallbacks)
            .chain(std::iter::once(roles.default))
            .filter_map(|wanted| {
                self.textures
                    .iter()
                    .find(|(_, role)| *role == wanted)
                    .map(|(path, _)| path.as_str())
            })
            .collect()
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
                ("../Textures/surface.dds", 0x20AF_06CE),
            ],
        );
        let Owmat::Material(material) = read(&data).unwrap() else {
            panic!("matériau attendu");
        };
        assert_eq!(material.shader, 0x21);
        assert_eq!(material.textures.len(), 3);
        assert_eq!(material.surface(), Some("../Textures/surface.dds"));
        assert_eq!(
            material.base_color(&ColorRoles::builtin()),
            Some("../Textures/color.dds")
        );
        assert_eq!(material.normals(), Some("../Textures/normal.dds"));
    }

    #[test]
    fn colour_role_depends_on_the_shader() {
        let roles = ColorRoles::builtin();
        let textures = [
            ("../Textures/n.dds", 0x2185_68E4),
            ("../Textures/c.dds", 0x6656_48E9),
        ];
        let Owmat::Material(terrain) = read(&writer::material(0x22, &textures)).unwrap() else {
            panic!("matériau attendu");
        };
        assert_eq!(terrain.base_color(&roles), Some("../Textures/c.dds"));
        assert_eq!(terrain.normals(), Some("../Textures/n.dds"));
        // Même rôle dans un shader non listé : pas de couleur devinée.
        let Owmat::Material(other) = read(&writer::material(0x40, &textures)).unwrap() else {
            panic!("matériau attendu");
        };
        assert_eq!(other.base_color(&roles), None);
    }

    #[test]
    fn role_tables_are_checked() {
        let roles = ColorRoles::builtin();
        assert_eq!(roles.default, ROLE_BASE_COLOR);
        assert_eq!(roles.by_shader.get(&0x33), Some(&0x49E5_C1E3));
        assert_eq!(roles.layers.get(&0x25), Some(&0xAD10_F602));
        assert!(
            roles
                .translucent
                .get(&0x26)
                .is_some_and(|o| *o > 0.0 && *o < 1.0)
        );
        let rock = Material {
            shader: 0x25,
            textures: vec![("a.dds".into(), 0xB067_E858), ("b.dds".into(), 0xAD10_F602)],
        };
        assert_eq!(rock.base_color(&roles), Some("a.dds"));
        assert_eq!(rock.layer(&roles), Some("b.dds"));
        // Écran : rôle principal, puis replis ; sRGB exigé.
        let screen = Material {
            shader: 0x32,
            textures: vec![
                ("ciel.dds".into(), 0xD569_F1CA),
                ("bc4.dds".into(), 0x3C0A_54FF),
            ],
        };
        assert_eq!(
            screen.base_color_candidates(&roles),
            ["bc4.dds", "ciel.dds"]
        );
        assert!(roles.srgb.contains(&0x32));
        assert!(roles.ghosts.contains(&0x32) && !roles.ghosts.contains(&0x21));
        assert_eq!(
            roles.blend("Materials/000000000AF0.owmat", 0x26),
            Some(Some(0.35))
        );
        assert_eq!(
            roles.blend("Materials/000000000001.owmat", 0x38),
            Some(None)
        );
        assert_eq!(
            roles.blend("Models/x/Materials/0000000024DC.owmat", 0x32),
            Some(Some(0.35))
        );
        assert_eq!(
            roles.blend("Models/x/Materials/0000000020C6.owmat", 0x32),
            Some(None)
        );
        assert_eq!(roles.blend("Materials/000000000001.owmat", 0x32), None);
        assert_eq!(
            roles.tint("Models/x/Materials/0000000024DC.owmat"),
            Some((0x5118_206D, 0.0))
        );
        assert_eq!(roles.tint("Materials/000000000001.owmat"), None);
        assert_eq!(
            roles.blend("Models/x/Materials/000000004F1B.owmat", 0x32),
            Some(None)
        );
        assert_eq!(
            roles.color("Models/x/Materials/000000004F1B.owmat"),
            Some(0xA26E_C15C)
        );
        assert_eq!(
            roles.masks.get(&0x22),
            Some(&(
                0x43FD_6D66,
                vec![("BC4".to_owned(), 0), ("BC1".to_owned(), 0)]
            ))
        );
        assert!(ColorRoles::parse("[default]\nrole = \"zz\"").is_err());
        let twice = "[default]\nrole = \"1\"\n[[shader]]\nshader = \"2\"\nrole = \"3\"\n\
                     [[shader]]\nshader = \"2\"\nrole = \"4\"";
        assert!(ColorRoles::parse(twice).is_err());
        assert!(ColorRoles::parse("[default]\nrole = \"1\"\nautre = 2").is_err());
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
