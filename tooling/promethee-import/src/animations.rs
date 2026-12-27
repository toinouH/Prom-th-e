// SPDX-License-Identifier: MIT
//! Choix des animations d'un héros (`data/animations.toml`) et lecture de
//! leurs fichiers, rangés par DataTool sous `Animations/` à côté du modèle.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::owanimclip::{self, Clip};
use crate::owentity;

const DEFAULT: &str = include_str!("../data/animations.toml");

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    model: Vec<Entry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    /// Nom dans le jeu → numéro du fichier.
    clips: BTreeMap<String, String>,
    /// De même, pour les mouvements à superposer à une autre animation.
    #[serde(default)]
    layers: BTreeMap<String, String>,
}

/// Animations trouvées, et ce qui a manqué.
#[derive(Debug, Default)]
pub struct Found {
    pub clips: Vec<(String, Clip)>,
    pub layers: Vec<(String, Clip)>,
    pub problems: Vec<String>,
}

impl Table {
    pub fn builtin() -> Self {
        toml::from_str(DEFAULT).expect("table livrée valide")
    }

    /// Animations choisies pour le modèle `model` (chemin du `.owmdl`).
    pub fn load(&self, model: &Path) -> Found {
        let mut found = Found::default();
        let id = model.file_stem().and_then(|stem| stem.to_str());
        let entry = self.model.iter().find(|entry| Some(&*entry.id) == id);
        let (Some(entry), Some(folder)) = (entry, model.parent()) else {
            return found;
        };
        let files = files(&folder.join("Animations"));
        let clips = entry.clips.iter().map(|entry| (entry, false));
        let layers = entry.layers.iter().map(|entry| (entry, true));
        for ((name, number), layer) in clips.chain(layers) {
            let Some(path) = files.get(number) else {
                found
                    .problems
                    .push(format!("animation {name} ({number}) absente"));
                continue;
            };
            let clip = std::fs::read(path)
                .map_err(|e| e.to_string())
                .and_then(|data| owanimclip::read(&data).map_err(|e| e.to_string()));
            match clip {
                Ok(clip) if layer => found.layers.push((name.clone(), clip)),
                Ok(clip) => found.clips.push((name.clone(), clip)),
                Err(error) => found.problems.push(format!("animation {name} : {error}")),
            }
        }
        found
    }
}

/// Modèles qui accompagnent le corps d'un héros, d'après les entités
/// exportées avec lui : son arme, et ses bras à la première personne.
#[derive(Debug, Default, PartialEq)]
pub struct Gear {
    pub weapon: Option<PathBuf>,
    pub arms: Option<PathBuf>,
}

/// Point d'attache de l'arme tenue en main.
pub const WEAPON_POINT: &str = "hardpoint_000A";

/// Cherche l'arme et les bras du héros dont `body` est le corps
/// (`<export>/Models/<modèle>/<modèle>.owmdl`).
pub fn gear(body: &Path) -> Gear {
    let mut gear = Gear::default();
    let Some(root) = body.ancestors().nth(3) else {
        return gear;
    };
    let read = |name: &str| {
        // Le nom vient d'un fichier : rester dans le dossier des entités.
        if name.contains(['/', '\\']) || name.contains("..") {
            return None;
        }
        let relative = format!("Entities/{name}/{name}.owentity");
        let entity = owentity::read(&std::fs::read(root.join(&relative)).ok()?).ok()?;
        let model = owentity::resolve(&relative, &entity).map(|(model, _)| root.join(model));
        Some((entity, model))
    };
    for (view, first_person) in [("Gameplay3P", false), ("Gameplay1P", true)] {
        let Some((entity, model)) = read(view) else {
            continue;
        };
        if first_person {
            gear.arms = model.filter(|path| path.is_file());
        }
        let held = entity
            .children
            .iter()
            .find(|c| c.point.as_deref() == Some(WEAPON_POINT));
        let weapon = held.and_then(|child| read(&child.name)?.1);
        gear.weapon = gear.weapon.or(weapon.filter(|path| path.is_file()));
    }
    gear
}

/// Fichiers `.owanimclip` d'un dossier et de ses sous-dossiers, par numéro.
pub fn files(folder: &Path) -> BTreeMap<String, PathBuf> {
    let mut folders = vec![folder.to_owned()];
    let mut files = BTreeMap::new();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|ext| ext == "owanimclip")
                && let Some(stem) = path.file_stem().and_then(|stem| stem.to_str())
            {
                files.insert(stem.to_owned(), path);
            }
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_covers_every_direction() {
        let table = Table::builtin();
        for entry in table.model.iter().filter(|e| e.clips.contains_key("run_0")) {
            for direction in 0..8 {
                assert!(entry.clips.contains_key(&format!("run_{direction}")));
            }
            let numbers: std::collections::BTreeSet<_> = entry.clips.values().collect();
            assert_eq!(numbers.len(), entry.clips.len(), "numéro en double");
        }
    }

    #[test]
    fn missing_files_are_reported() {
        let found = Table::builtin().load(Path::new("nulle/part/000000001137.owmdl"));
        assert!(found.clips.is_empty() && found.problems.len() >= 12);
        assert!(
            Table::builtin()
                .load(Path::new("autre.owmdl"))
                .problems
                .is_empty()
        );
    }
}
