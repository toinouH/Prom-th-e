// SPDX-License-Identifier: MIT
//! Animations des capacités et des sauts, d'après les tables du jeu.
//!
//! Le graphe d'une capacité joue une animation par son alias (`.014`), le même
//! pour le corps, les bras et l'arme. Chacun a sa table (`.021`) : à un alias
//! correspond un arbre (`.020`) et ses fichiers. Rien n'est deviné d'après le
//! mouvement ; un alias absent de la table est simplement laissé de côté.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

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
    /// Pareil, mais selon le cas : son numéro (`.06E`), et l'animation.
    ends: Vec<(u32, String)>,
    /// Alias que choisit cet arbre quand rien de particulier n'arrive (ni saut,
    /// ni accroupi…).
    default: Option<u64>,
}

impl Entry {
    /// Animation du regard droit devant : au milieu de celles d'une visée, en
    /// hauteur (3) ou aussi de côté (9). Sinon la première.
    fn straight(&self) -> usize {
        match self.clips.iter().flatten().count() {
            count @ (3 | 9) => count / 2,
            _ => 0,
        }
    }
}

/// Un nœud qui choisit par catégorie : la dernière, 0, vaut pour toutes les
/// autres. Il désigne un nœud qui joue un alias.
fn default(data: &Value) -> Option<u64> {
    let nodes = list(&data["m_nodes"]);
    let choice = nodes.iter().find(|node| node["m_9F7CA0BB"].is_array())?;
    let place = list(&choice["m_9F7CA0BB"])
        .iter()
        .position(|category| category.as_u64() == Some(0))?;
    let node = list(&choice["m_540E2FC8"]).get(place)?.as_u64()?;
    let alias = nodes.get(usize::try_from(node).ok()?)?["m_F9C9453C"].as_str()?;
    let alias = u64::from_str_radix(alias.strip_prefix("0x")?, 16).ok()?;
    // Sans la famille de la fiche.
    Some(alias & 0xFFFF_FFFF)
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
        let slots = list(&item["m_onFinished"]["m_slotAnims"]);
        let end = match slots {
            [only] => number(&only["m_animation"]),
            _ => None,
        };
        let slot = |slot: &Value| {
            let id = u32::from_str_radix(&number(&slot["m_animSlotID"])?, 16).ok()?;
            Some((id, number(&slot["m_animation"])?))
        };
        let ends = slots.iter().filter_map(slot).collect();
        let tree = number(&item["m_C0214513"])?;
        Some((
            alias.as_u64()?,
            Entry {
                tree,
                clips,
                end,
                ends,
                default: default(&item["m_gameData"]),
            },
        ))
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
        for kind in ["", "sprint_"] {
            leaps(table, &files, kind, roles);
        }
        if !roles.contains_key("idle") {
            stance(table, &files, roles);
        }
        let idle = roles.get("idle").map(|(path, _)| path.clone());
        for (button, aliases) in &self.aliases {
            // Un seul alias du graphe a une entrée dans une table donnée.
            let Some(entry) = aliases.iter().find_map(|alias| table.get(alias)) else {
                continue;
            };
            // Un arbre qui ne fait que choisir : on suit son choix par défaut.
            let chosen = entry.default.and_then(|alias| table.get(&alias));
            let entry = chosen.unwrap_or(entry);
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
            } else if let Some(path) = clip(chosen.map_or(0, Entry::straight)) {
                // `Animations/<priorité>/<groupe>/<numéro>` : 4, superposé.
                let priority = path.ancestors().nth(2).and_then(Path::file_name);
                let (name, way) = if priority.is_some_and(|priority| priority == "4") {
                    (format!("{button}_over"), Use::Layer)
                } else {
                    ((*button).to_owned(), Use::Whole)
                };
                roles.insert(name, (path, way));
            }
            if let Some(path) = entry.end.as_ref().and_then(|end| files.get(end)) {
                roles.insert(format!("{button}_end"), (path.clone(), Use::Layer));
            }
        }
    }
}

/// Un corps sans jambes (robot, drone) n'a pas de course où reconnaître
/// l'arrêt. Sa table a une entrée de cinq fichiers par posture : la pose, tenue
/// au début et à la fin, et à la quatrième place son balancement, superposé. La
/// posture au repos est celle qu'on retrouve au milieu d'un regard en hauteur
/// (bas, droit, haut).
fn stance(table: &HashMap<u64, Entry>, files: &BTreeMap<String, PathBuf>, roles: &mut Roles) {
    let straight = |pose: &String| {
        let mut looks = table.values().filter(|entry| entry.clips.len() == 3);
        looks.any(|entry| entry.clips[1].as_ref() == Some(pose))
    };
    let postures = table.iter().filter_map(|(alias, entry)| {
        let [Some(pose), _, _, Some(sway), Some(last)] = entry.clips.as_slice() else {
            return None;
        };
        (pose == last && pose != sway && straight(pose)).then_some((alias, pose, sway))
    });
    let Some((_, pose, sway)) = postures.min_by_key(|(alias, ..)| **alias) else {
        return;
    };
    for (name, clip, way) in [("idle", pose, Use::Whole), ("sway", sway, Use::Layer)] {
        if let Some(path) = files.get(clip) {
            roles.insert(name.to_owned(), (path.clone(), way));
        }
    }
}

/// Directions d'un saut, dans l'ordre du jeu : avant, avant-droite, droite…
const TURNS: [usize; 8] = [0, 7, 6, 5, 4, 3, 2, 1];

/// Complète les sauts reconnus au mouvement par ce que dit la table : son
/// entrée est celle où ils se trouvent. Un saut y a quatre temps de même
/// longueur, une place par direction et une sur place : impulsion (`leap`),
/// envol (`jump`), chute (`fall`), et un quatrième qui ne sert pas ici ; puis la
/// réception (`land`), choisie par numéro quand il finit.
fn leaps(
    table: &HashMap<u64, Entry>,
    files: &BTreeMap<String, PathBuf>,
    kind: &str,
    roles: &mut Roles,
) {
    let known = |name: &str| {
        let (path, _) = roles.get(&format!("{kind}{name}"))?;
        Some(path.file_stem()?.to_str()?.to_owned())
    };
    // Directions de chaque temps ; sur place vient en dernier.
    let layout = |entry: &Entry| match entry.clips.len() {
        36 => Some(&TURNS[..]),
        20 => Some(&WAYS[..]),
        _ => None,
    };
    let names: Vec<(usize, Option<usize>, String)> = ["jump", "fall"]
        .into_iter()
        .zip(1..)
        .flat_map(|(name, time)| {
            (0..8)
                .map(Some)
                .chain([None])
                .map(move |way| (name, time, way))
        })
        .filter_map(|(name, time, way)| {
            let name = way.map_or(name.to_owned(), |way| format!("{name}_{way}"));
            Some((time, way, known(&name)?))
        })
        .collect();
    // Combien de fichiers reconnus sont bien à leur place.
    let agreed = |entry: &Entry, ways: &[usize]| {
        let there = |(time, way, clip): &&(usize, Option<usize>, String)| {
            let at = way.map_or(Some(ways.len()), |way| ways.iter().position(|w| *w == way));
            at.is_some_and(|at| entry.clips[time * (ways.len() + 1) + at].as_ref() == Some(clip))
        };
        names.iter().filter(there).count()
    };
    let found = table
        .iter()
        .filter_map(|(alias, entry)| {
            let ways = layout(entry)?;
            Some((agreed(entry, ways), std::cmp::Reverse(*alias), entry, ways))
        })
        .max_by_key(|(count, alias, ..)| (*count, *alias));
    let Some((_, _, entry, ways)) = found.filter(|(count, ..)| count * 2 > names.len()) else {
        return;
    };
    let mut add = |name: String, clip: &str, way: Use| {
        if let Some(path) = files.get(clip) {
            roles.insert(format!("{kind}{name}"), (path.clone(), way));
        }
    };
    let times = [
        ("leap", Use::Whole),
        ("jump", Use::Whole),
        ("fall", Use::First),
    ];
    for (time, (name, way)) in times.into_iter().enumerate() {
        let clip = |at: usize| entry.clips[time * (ways.len() + 1) + at].as_deref();
        if let Some(clip) = clip(ways.len()) {
            add(name.to_owned(), clip, way);
        }
        for (at, turn) in ways.iter().enumerate() {
            if let Some(clip) = clip(at) {
                add(format!("{name}_{turn}"), clip, way);
            }
        }
    }
    for (id, clip) in &entry.ends {
        match id {
            1 => add("land".to_owned(), clip, Use::Layer),
            2..=9 => add(
                format!("land_{}", TURNS[*id as usize - 2]),
                clip,
                Use::Layer,
            ),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeSet;

    /// Une table à quatre directions : les sauts reconnus la désignent, elle
    /// donne l'impulsion et la réception, et corrige une direction.
    #[test]
    fn a_table_completes_the_recognised_jumps() {
        let clips = (0..20).map(|at| Some(format!("{at:012X}")));
        let entry = Entry {
            clips: clips.collect(),
            ends: vec![(1, "A1".to_owned()), (4, "A4".to_owned())],
            ..Entry::default()
        };
        let other = Entry {
            clips: vec![None; 36],
            ..Entry::default()
        };
        let table = HashMap::from([(7, entry), (6, other)]);
        let names = (0..20).map(|at| format!("{at:012X}"));
        let names = names.chain(["A1".to_owned(), "A4".to_owned()]);
        let files = names.map(|name| {
            (
                name.clone(),
                PathBuf::from(format!("0/32/{name}.owanimclip")),
            )
        });
        let files: BTreeMap<_, _> = files.collect();
        let role = |clip: &str, way| (files[&format!("{clip:0>12}")].clone(), way);
        let mut roles = Roles::from([
            ("jump_0".to_owned(), role("5", Use::Whole)),
            ("jump_6".to_owned(), role("6", Use::Whole)),
            ("jump_2".to_owned(), role("9", Use::Whole)),
            ("fall_0".to_owned(), role("A", Use::First)),
        ]);
        leaps(&table, &files, "", &mut roles);
        assert_eq!(roles["leap_0"], role("0", Use::Whole));
        assert_eq!(roles["leap"], role("4", Use::Whole));
        assert_eq!(roles["jump"], role("9", Use::Whole));
        assert_eq!(roles["jump_2"], role("8", Use::Whole));
        assert_eq!(roles["fall"], role("E", Use::First));
        assert_eq!(roles["land"].1, Use::Layer);
        assert!(roles["land_6"].0.ends_with("A4.owanimclip"));
        // Sans saut de sprint reconnu, rien n'est inventé.
        leaps(&table, &files, "sprint_", &mut roles);
        assert!(!roles.keys().any(|name| name.starts_with("sprint")));
    }

    #[test]
    fn a_body_without_legs_stands_as_its_table_says() {
        let entry = |clips: &[&str]| Entry {
            clips: clips.iter().map(|clip| Some((*clip).to_owned())).collect(),
            ..Entry::default()
        };
        let mut table = HashMap::from([
            (1, entry(&["A", "X", "X", "B", "A"])),
            (2, entry(&["C", "X", "X", "D", "C"])),
            (3, entry(&["low", "C", "high"])),
        ]);
        let files = ["A", "B", "C", "D"].map(|name| (name.to_owned(), PathBuf::from(name)));
        let files = BTreeMap::from(files);
        let mut roles = Roles::new();
        stance(&table, &files, &mut roles);
        assert_eq!(roles["idle"], ("C".into(), Use::Whole));
        assert_eq!(roles["sway"], ("D".into(), Use::Layer));
        // Sans regard pour désigner la posture, rien n'est inventé.
        table.remove(&3);
        roles.clear();
        stance(&table, &files, &mut roles);
        assert!(roles.is_empty());
    }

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
            ("ability1", BTreeSet::from([46, 99])),
            ("ability2", BTreeSet::from([7])),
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

    #[test]
    fn a_choosing_tree_leads_to_its_default_and_looks_straight() {
        let set = json!({
            "m_0F898B40": [22, 94],
            "m_blendTreeItems": [
                { "m_C0214513": "000000000056.020", "m_gameData": { "m_nodes": [
                    { "m_9F7CA0BB": [101, 9, 0], "m_540E2FC8": [1, 3, 2] },
                    { "m_F9C9453C": "0xC8000000000005C" },
                    { "m_F9C9453C": "0xC8000000000005E" },
                    { "m_F9C9453C": "0xC8000000000005F" } ] } },
                { "m_C0214513": "000000000054.020", "m_F6E6D4B1": {
                    "m_5AD927D3": ["0000000000A1.006", "0000000000A2.006", "0000000000A3.006", null] } } ]
        });
        let table = entries(&set);
        assert_eq!(table[&22].default, Some(94));
        assert_eq!((table[&94].default, table[&94].straight()), (None, 1));
    }
}
