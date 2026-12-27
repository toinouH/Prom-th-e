// SPDX-License-Identifier: MIT
//! Choix des animations d'un héros (`recognize`, puis les exceptions de
//! `data/animations.toml`) et lecture de
//! leurs fichiers, rangés par DataTool sous `Animations/` à côté du modèle.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::owanimclip::{self, Clip};
use crate::owentity;
use crate::recognize::{Roles, Use};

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
    #[serde(default)]
    clips: BTreeMap<String, String>,
    /// De même, pour les mouvements à superposer à une autre animation.
    #[serde(default)]
    layers: BTreeMap<String, String>,
}

/// Animations trouvées (nom et contenu), et ce qui a manqué.
#[derive(Debug, Default)]
pub struct Found {
    pub clips: Vec<(String, Clip)>,
    pub layers: Vec<(String, Clip)>,
    /// Numéros choisis, pour le rapport.
    pub chosen: Vec<String>,
    pub problems: Vec<String>,
}

impl Table {
    pub fn builtin() -> Self {
        toml::from_str(DEFAULT).expect("table livrée valide")
    }

    /// Animations du modèle `model` (chemin du `.owmdl`) : celles que la table
    /// lui donne, et sinon les rôles reconnus.
    pub fn load(&self, model: &Path, recognized: &Roles) -> Found {
        let mut found = Found::default();
        let mut roles = recognized.clone();
        let id = model.file_stem().and_then(|stem| stem.to_str());
        if let Some(entry) = self.model.iter().find(|entry| Some(&*entry.id) == id) {
            let files = files(&model.parent().unwrap_or(Path::new(".")).join("Animations"));
            let clips = entry.clips.iter().map(|entry| (entry, Use::Whole));
            let layers = entry.layers.iter().map(|entry| (entry, Use::Layer));
            for ((name, number), way) in clips.chain(layers) {
                match files.get(number) {
                    Some(path) => {
                        roles.insert(name.clone(), (path.clone(), way));
                    }
                    None => found
                        .problems
                        .push(format!("animation {name} ({number}) absente")),
                }
            }
        }
        for (name, (path, way)) in roles {
            let clip = std::fs::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|data| owanimclip::read(&data).map_err(|e| e.to_string()));
            let clip = match clip {
                Ok(clip) => clip,
                Err(error) => {
                    found.problems.push(format!("animation {name} : {error}"));
                    continue;
                }
            };
            let number = path.file_stem().and_then(|stem| stem.to_str());
            let number = number.unwrap_or_default().trim_start_matches('0');
            found.chosen.push(format!("{name} {number}"));
            match way {
                Use::Whole => found.clips.push((name, clip)),
                Use::Layer => found.layers.push((name, clip)),
                Use::First => found.clips.push((name, clip.still())),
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

/// Points d'attache de l'arme : main droite, puis main gauche.
pub const WEAPON_POINT: &str = "hardpoint_000A";
pub const LEFT_POINT: &str = "hardpoint_000B";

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
    fn missing_files_are_reported() {
        let load = |path: &str| Table::builtin().load(Path::new(path), &Roles::new());
        let found = load("nulle/part/0000000013C6.owmdl");
        assert!(found.clips.is_empty() && !found.problems.is_empty());
        assert!(load("autre.owmdl").problems.is_empty());
    }

    /// La table l'emporte sur ce qui a été reconnu.
    #[test]
    fn the_table_comes_after_recognition() {
        let table = "[[model]]\nid = \"A\"\n[model.clips]\nidle = \"B\"";
        let table: Table = toml::from_str(table).unwrap();
        let roles = Roles::from([("run".to_owned(), ("absent".into(), Use::Whole))]);
        let found = table.load(Path::new("A.owmdl"), &roles);
        assert_eq!(found.problems.len(), 2, "{:?}", found.problems);
    }
}
