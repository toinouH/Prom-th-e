// SPDX-License-Identifier: MIT
//! Animations des capacités, d'après les tables du jeu.
//!
//! Le graphe d'une capacité joue une animation par son alias (`.014`), le même
//! pour le corps, les bras et l'arme. Chacun a sa table (`.021`) : à un alias
//! correspond un arbre (`.020`) et ses fichiers. Rien n'est deviné d'après le
//! mouvement ; un alias absent de la table est simplement laissé de côté.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use promethee_kits::Button;
use serde_json::Value;

use crate::abilities::Aliases;
use crate::animations::files;
use crate::recognize::{Roles, Use};

/// Nœud d'un arbre qui choisit parmi quatre directions, et le nom de celles-ci
/// (tous les 45° vers la gauche, comme `run_0`…) dans l'ordre du jeu : avant,
/// droite, arrière, gauche.
const STRAFE: &str = "STUAnimNode_Strafe";
const WAYS: [usize; 4] = [0, 6, 4, 2];

/// Ce qu'un alias joue.
#[derive(Clone, Debug, Default, PartialEq)]
struct Entry {
    tree: String,
    /// Numéros des fichiers, à leur place dans l'arbre.
    clips: Vec<Option<String>>,
    /// Enchaîné quand l'animation finit.
    end: Option<String>,
}

/// Tables d'un export de `stu-dump`.
#[derive(Debug, Default)]
pub struct Moves {
    /// Par modèle (`0000000002B1`), puis par alias.
    models: HashMap<String, HashMap<u64, Entry>>,
    strafing: HashSet<String>,
    aliases: Aliases,
}

/// `0000000004BB.006` → `0000000004BB`.
fn number(value: &Value) -> Option<String> {
    let (number, _) = value.as_str()?.split_once('.')?;
    Some(number.to_owned())
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn entries(set: &Value) -> HashMap<u64, Entry> {
    let aliases = list(&set["m_0F898B40"]).iter();
    let items = aliases.zip(list(&set["m_blendTreeItems"]));
    let items = items.filter_map(|(alias, item)| {
        let mut clips: Vec<_> = list(&item["m_F6E6D4B1"]["m_5AD927D3"])
            .iter()
            .map(number)
            .collect();
        if clips.is_empty() {
            // Un arbre sans réglage : son animation est dans ses données.
            let data = list(&item["m_gameData"]["m_animDatas"]).iter();
            let ids = data.filter_map(|data| data["m_animationID"].as_u64());
            clips = ids.map(|id| Some(format!("{id:012X}"))).collect();
        }
        let end = match list(&item["m_onFinished"]["m_slotAnims"]) {
            [only] => number(&only["m_animation"]),
            _ => None,
        };
        let tree = number(&item["m_C0214513"])?;
        Some((alias.as_u64()?, Entry { tree, clips, end }))
    });
    items.collect()
}

impl Moves {
    pub fn read(folder: &Path, aliases: Aliases) -> Result<Self, String> {
        let failed = |path: &Path, error: String| format!("{} : {error}", path.display());
        let mut found = Self {
            aliases,
            ..Self::default()
        };
        let (mut sets, mut models) = (HashMap::new(), Vec::new());
        let files = std::fs::read_dir(folder).map_err(|e| failed(folder, e.to_string()))?;
        for file in files {
            let path = file.map_err(|e| failed(folder, e.to_string()))?.path();
            let name = path.file_name().and_then(|name| name.to_str());
            let mut parts = name.unwrap_or_default().split('.');
            let (Some(id), Some(kind), Some("json")) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            if !matches!(kind, "003" | "020" | "021") {
                continue;
            }
            let text = std::fs::read_to_string(&path).map_err(|e| failed(&path, e.to_string()))?;
            match kind {
                "020" if text.contains(STRAFE) => {
                    found.strafing.insert(id.to_owned());
                }
                "021" => {
                    let text = text.trim_start_matches('\u{feff}');
                    let set = serde_json::from_str(text);
                    let set: Value = set.map_err(|e| failed(&path, e.to_string()))?;
                    sets.insert(id.to_owned(), entries(&set));
                }
                "003" => {
                    let field = |name: &str| {
                        let (_, value) = text.split_once(&format!("\"{name}\": \""))?;
                        Some(value.split(['.', '"']).next()?.to_owned())
                    };
                    models.extend(field("m_model").zip(field("m_animBlendTreeSet")));
                }
                _ => {}
            }
        }
        // Le même corps sert à d'autres entités (menus…), aux tables réduites.
        for (model, set) in models {
            let Some(set) = sets.get(&set) else { continue };
            let known = found.models.entry(model).or_default();
            if known.len() < set.len() {
                known.clone_from(set);
            }
        }
        Ok(found)
    }

    /// Ajoute à `roles` les animations de capacité du modèle `path` :
    /// `ability1` et `ability2`, prises telles quelles ; `ability1_0`,
    /// `_2`, `_4` et `_6` (par direction), `ability1_over` et `ability1_end`
    /// (quand elle finit), à superposer.
    pub fn add(&self, path: &Path, roles: &mut Roles) {
        let id = path.file_stem().and_then(|stem| stem.to_str());
        let Some(table) = id.and_then(|id| self.models.get(id)) else {
            return;
        };
        let files = files(&path.parent().unwrap_or(Path::new(".")).join("Animations"));
        let idle = roles.get("idle").map(|(path, _)| path.clone());
        for (button, aliases) in &self.aliases {
            let button = match button {
                Button::Ability1 => "ability1",
                Button::Ability2 => "ability2",
                Button::SecondaryFire => continue,
            };
            // Un seul alias du graphe a une entrée dans une table donnée.
            let Some(entry) = aliases.iter().find_map(|alias| table.get(alias)) else {
                continue;
            };
            let clip = |at: usize| {
                let path = files.get(entry.clips.get(at)?.as_ref()?)?;
                // L'arrêt lui-même : le jeu cache le personnage.
                (Some(path) != idle.as_ref()).then(|| path.clone())
            };
            if self.strafing.contains(&entry.tree) {
                for (at, way) in WAYS.into_iter().enumerate() {
                    if let Some(path) = clip(at) {
                        roles.insert(format!("{button}_{way}"), (path, Use::Layer));
                    }
                }
            } else if let Some(path) = clip(0) {
                // `Animations/<priorité>/<groupe>/<numéro>` : 4, superposé.
                let priority = path.ancestors().nth(2).and_then(Path::file_name);
                let (name, way) = if priority.is_some_and(|priority| priority == "4") {
                    (format!("{button}_over"), Use::Layer)
                } else {
                    (button.to_owned(), Use::Whole)
                };
                roles.insert(name, (path, way));
            }
            if let Some(path) = entry.end.as_ref().and_then(|end| files.get(end)) {
                roles.insert(format!("{button}_end"), (path.clone(), Use::Layer));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeSet;

    /// Export et fichiers inventés : un bond par direction, et un geste qui
    /// s'enchaîne.
    #[test]
    fn an_alias_leads_to_its_files() {
        let root = std::env::temp_dir().join(format!("moves-{}", std::process::id()));
        let model = root.join("0000000000AA.00C");
        for (folder, clip) in [("4/0", "B1"), ("4/0", "B2"), ("0/1", "C1"), ("4/1", "C2")] {
            let folder = model.join("Animations").join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join(format!("{clip:0>12}.owanimclip")), b"").unwrap();
        }
        let set = json!({
            "m_0F898B40": [46, 7, 3],
            "m_blendTreeItems": [
                { "m_C0214513": "00000000000C.020", "m_F6E6D4B1": { "m_5AD927D3":
                    ["0000000000B1.006", "0000000000B2.006", null, null, null] } },
                { "m_C0214513": "0000000000A6.020",
                  "m_gameData": { "m_animDatas": [{ "m_animationID": 0xC1 }] },
                  "m_onFinished": { "m_slotAnims": [{ "m_animation": "0000000000C2.006" }] } },
                { "m_C0214513": "0000000000A6.020" },
            ],
        });
        let sheet = |name: &str, value: Value| {
            let text = serde_json::to_string_pretty(&value).unwrap();
            std::fs::write(root.join(format!("{name}.json")), text).unwrap();
        };
        sheet("000000000004.021", set);
        sheet("00000000000C.020", json!({ "$type": STRAFE }));
        sheet(
            "0000000000A6.020",
            json!({ "$type": "STUAnimNode_Animation" }),
        );
        sheet(
            "000000000001.003",
            json!({ "m_model": "0000000000AA.00C", "m_animBlendTreeSet": "000000000004.021" }),
        );
        let aliases = vec![
            (Button::Ability1, BTreeSet::from([46, 99])),
            (Button::Ability2, BTreeSet::from([7])),
        ];
        let moves = Moves::read(&root, aliases).unwrap();
        let mut roles = Roles::new();
        moves.add(&model.join("0000000000AA.owmdl"), &mut roles);
        moves.add(&root.join("0000000000AB.owmdl"), &mut roles);
        std::fs::remove_dir_all(&root).unwrap();
        let found: Vec<_> = roles
            .iter()
            .map(|(name, (path, way))| {
                let stem = path.file_stem().unwrap().to_str().unwrap();
                (name.as_str(), stem.trim_start_matches('0'), *way)
            })
            .collect();
        assert_eq!(
            found,
            [
                ("ability1_0", "B1", Use::Layer),
                ("ability1_6", "B2", Use::Layer),
                ("ability2", "C1", Use::Whole),
                ("ability2_end", "C2", Use::Layer),
            ]
        );
    }
}
