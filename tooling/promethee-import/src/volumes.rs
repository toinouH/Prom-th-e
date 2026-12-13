// SPDX-License-Identifier: MIT
//! Volumes de collision du jeu, reconnus à la texture de couleur de leur
//! matériau : voir `data/collision-volumes.toml`.

use promethee_sim::collision::flags;

/// Table livrée.
pub const DEFAULT_VOLUMES: &str = include_str!("../data/collision-volumes.toml");

/// Règles de collision par texture (index de la ressource).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Volumes {
    by_texture: std::collections::HashMap<u64, u8>,
    /// Règles par sous-partie de modèle : (index du modèle, rang du
    /// sous-maillage dans le `.owmdl`).
    by_part: std::collections::HashMap<(u64, usize), u8>,
}

#[derive(serde::Deserialize)]
struct VolumesFile {
    #[serde(default)]
    volume: Vec<VolumeEntry>,
    #[serde(default)]
    part: Vec<PartEntry>,
}

#[derive(serde::Deserialize)]
struct PartEntry {
    model: String,
    parts: Vec<usize>,
    rules: Vec<String>,
    #[allow(dead_code)]
    source: String,
}

fn parse_rules(list: &[String]) -> Result<u8, String> {
    let mut rules = 0u8;
    for rule in list {
        rules |= match rule.as_str() {
            "no_walk" => flags::NO_WALK,
            "player_only" => flags::PLAYER_ONLY,
            "no_grapple" => flags::NO_GRAPPLE,
            other => return Err(format!("règle « {other} » inconnue")),
        };
    }
    Ok(rules)
}

/// Index hexadécimal au début du nom de fichier d'un chemin.
fn stem_index(path: &str) -> Option<u64> {
    hex(path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .split('.')
        .next()
        .unwrap_or(""))
}

#[derive(serde::Deserialize)]
struct VolumeEntry {
    texture: String,
    rules: Vec<String>,
    #[allow(dead_code)]
    source: String,
}

fn hex(text: &str) -> Option<u64> {
    let digits = text.trim();
    let digits = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
        .unwrap_or(digits);
    u64::from_str_radix(digits, 16).ok()
}

impl Volumes {
    pub fn parse(text: &str) -> Result<Self, String> {
        let file: VolumesFile = toml::from_str(text).map_err(|e| e.to_string())?;
        let mut by_texture = std::collections::HashMap::new();
        for entry in file.volume {
            let texture = hex(&entry.texture)
                .ok_or_else(|| format!("texture « {} » illisible", entry.texture))?;
            let rules = parse_rules(&entry.rules)?;
            if rules == 0 {
                return Err(format!("texture {}: aucune règle", entry.texture));
            }
            by_texture.insert(texture, rules);
        }
        let mut by_part = std::collections::HashMap::new();
        for entry in file.part {
            let model =
                hex(&entry.model).ok_or_else(|| format!("modèle « {} » illisible", entry.model))?;
            let rules = parse_rules(&entry.rules)?;
            if rules == 0 || entry.parts.is_empty() {
                return Err(format!("modèle {}: aucune règle ou partie", entry.model));
            }
            for part in entry.parts {
                by_part.insert((model, part), rules);
            }
        }
        Ok(Self {
            by_texture,
            by_part,
        })
    }

    pub fn builtin() -> Self {
        Self::parse(DEFAULT_VOLUMES).expect("table livrée valide")
    }

    /// Règles du volume dont la texture de couleur est `path` (nom du
    /// fichier : index hexadécimal, ex. `Textures/000000001B8D.dds`) ; 0 si
    /// ce n'est pas un volume connu.
    pub fn rules(&self, path: &str) -> u8 {
        stem_index(path)
            .and_then(|index| self.by_texture.get(&index).copied())
            .unwrap_or(0)
    }

    /// Règles de la sous-partie `part` (rang dans le `.owmdl`) du modèle
    /// `model_path` (ex. `Models/000000001986.00C/000000001986.owmdl`) ; 0
    /// si ce n'est pas un volume.
    pub fn part_rules(&self, model_path: &str, part: usize) -> u8 {
        stem_index(model_path)
            .and_then(|model| self.by_part.get(&(model, part)).copied())
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_table_knows_the_practice_range_volumes() {
        let volumes = Volumes::builtin();
        assert_eq!(
            volumes.rules("Models/00000000078C.00C/Textures/000000001B8D.dds"),
            flags::PLAYER_ONLY | flags::NO_WALK | flags::NO_GRAPPLE
        );
        assert_eq!(
            volumes.rules("..\\Textures\\000000001BA4.dds"),
            flags::PLAYER_ONLY
        );
        assert_eq!(volumes.rules("Textures/000000001B8E.dds"), 0);
        assert_eq!(volumes.rules("Textures/rouge.dds"), 0);
        let rails = "Models/000000001986.00C/000000001986.owmdl";
        assert_eq!(volumes.part_rules(rails, 0), flags::PLAYER_ONLY);
        assert_eq!(volumes.part_rules(rails, 1), flags::PLAYER_ONLY);
        assert_eq!(volumes.part_rules(rails, 2), 0);
    }

    #[test]
    fn bad_tables_are_rejected() {
        let entry = |rules: &str| {
            format!("[[volume]]\ntexture = \"0x1\"\nrules = [{rules}]\nsource = \"t\"\n")
        };
        assert!(Volumes::parse(&entry("\"fly\"")).is_err());
        assert!(Volumes::parse(&entry("")).is_err());
        assert!(Volumes::parse(&entry("\"no_walk\"")).is_ok());
    }
}
