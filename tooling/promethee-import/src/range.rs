// SPDX-License-Identifier: MIT
//! Champ de tir : place des robots et point de départ, d'après les entités
//! posées sur la carte (`stu-dump … carte:<nom>`), et arme des robots, d'après
//! l'export de l'un d'eux.

use std::path::Path;

use promethee_kits::range::{ArmsEntry, FORMAT, RangeFile, Spot};
use serde::Deserialize;
use serde_json::Value;

use crate::fx::{deep, follow, index};

/// Réglages d'une entité posée : un robot qui apparaît là, ou un repère. Les
/// repères nommés sont ceux que le mode de jeu va chercher pour ses robots ; les
/// autres jalonnent leurs rondes.
const SPAWNER: &str = "STUECAISpawnerInstanceData";
const HINT: &str = "STUECHintPointInstanceData";
/// Salle où une équipe apparaît. DataTool ne connaît pas son nom ; elle cite
/// l'équipe.
const ROOM: &str = "STU_7D175935";
const VOLLEY: &str = "STUStatescriptStateWeaponVolley";

#[derive(Debug, Deserialize)]
struct Variant {
    entities: Vec<Placed>,
}

#[derive(Debug, Deserialize)]
struct Placed {
    position: Axes,
    rotation: Axes,
    #[serde(default)]
    settings: Vec<Value>,
}

/// `teVec3` ou `teQuat`.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
struct Axes {
    x: f32,
    y: f32,
    z: f32,
    #[serde(default)]
    w: f32,
}

impl Placed {
    fn setting(&self, kind: &str) -> Option<&Value> {
        let mut settings = self.settings.iter();
        settings.find(|setting| setting["$type"].as_str() == Some(kind))
    }

    fn spot(&self) -> Spot {
        Spot {
            position: [self.position.x, self.position.y, self.position.z],
            // Tout est posé debout.
            yaw: turn(2.0 * self.rotation.y.atan2(self.rotation.w)),
            fires: false,
            still: false,
        }
    }
}

/// Ramène un angle entre -π et π.
fn turn(angle: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    (angle + PI).rem_euclid(TAU) - PI
}

/// Robots et départ de la variante qui a le plus de robots.
fn places(folder: &Path) -> Result<(Vec<Spot>, Option<Spot>), String> {
    let mut best = (Vec::new(), None);
    let files = std::fs::read_dir(folder).map_err(|e| format!("{} : {e}", folder.display()))?;
    let mut paths = Vec::new();
    for file in files {
        paths.push(file.map_err(|e| e.to_string())?.path());
    }
    paths.sort();
    for path in paths {
        let text = std::fs::read_to_string(&path);
        let text = text.map_err(|e| format!("{} : {e}", path.display()))?;
        let variant: Variant = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("{} : {e}", path.display()))?;
        let robots = variant.entities.iter().filter(|entity| {
            let named = |hint: &Value| hint["m_identifier"].is_string();
            entity.setting(SPAWNER).is_some() || entity.setting(HINT).is_some_and(named)
        });
        let robots: Vec<_> = robots.map(Placed::spot).collect();
        if robots.len() <= best.0.len() {
            continue;
        }
        // La salle la plus proche des robots.
        let away = |spot: &Spot| -> f32 {
            let far = |robot: &Spot| -> f32 {
                let pairs = robot.position.iter().zip(&spot.position);
                pairs.map(|(a, b)| (a - b).powi(2)).sum::<f32>().sqrt()
            };
            robots.iter().map(far).sum()
        };
        let rooms = variant.entities.iter();
        let rooms = rooms.filter(|entity| entity.setting(ROOM).is_some());
        let start = rooms
            .map(Placed::spot)
            .min_by(|a, b| away(a).total_cmp(&away(b)));
        best = (robots, start);
    }
    if best.0.is_empty() {
        return Err(format!("{} : aucun robot posé", folder.display()));
    }
    Ok(best)
}

/// Robots que le jeu place sans que ses fichiers le disent, relevés en jeu.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Noted {
    robot: Vec<NotedRobot>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NotedRobot {
    map: String,
    position: [f32; 3],
    yaw: f32,
    fires: bool,
}

fn noted(name: &str) -> impl Iterator<Item = Spot> {
    let table = include_str!("../data/robots.toml");
    let table: Noted = toml::from_str(table).expect("table livrée");
    let own = table.robot.into_iter().filter(move |one| one.map == name);
    own.map(|one| Spot {
        position: one.position,
        yaw: one.yaw,
        fires: one.fires,
        still: true,
    })
}

/// Arme du premier graphe qui tire une salve aux réglages fixes.
fn arms(folder: &Path) -> Result<Option<ArmsEntry>, String> {
    let files = std::fs::read_dir(folder).map_err(|e| format!("{} : {e}", folder.display()))?;
    let mut paths = Vec::new();
    for file in files {
        paths.push(file.map_err(|e| e.to_string())?.path());
    }
    paths.sort();
    for path in paths {
        let graph = path.to_string_lossy().ends_with(".01B.json");
        if !graph || !std::fs::read_to_string(&path).is_ok_and(|text| text.contains(VOLLEY)) {
            continue;
        }
        if let Some(arms) = deep(&path, volley)? {
            return Ok(Some(arms));
        }
    }
    Ok(None)
}

fn volley(graph: &Value) -> Option<ArmsEntry> {
    let mut known = std::collections::HashMap::new();
    index(graph, &mut known);
    let mut nodes: Vec<_> = known.iter().collect();
    nodes.sort_by_key(|(id, _)| **id);
    nodes.into_iter().find_map(|(_, node)| {
        if node["$type"].as_str() != Some(VOLLEY) {
            return None;
        }
        let of = |parent: &Value, field: &str| -> Option<f32> {
            let value = follow(&parent[field], &known);
            value["m_value"].as_f64().map(|value| value as f32)
        };
        let fade = follow(&node["m_6396149F"], &known);
        let hurt = follow(&fade["m_modifyHealth"], &known);
        let amount = follow(&hurt["m_amount"], &known);
        // Un nombre, ou un calcul qui n'en contient qu'un.
        let damage = amount["m_value"].as_f64().or_else(|| {
            let formula = follow(&amount["m_expression"], &known);
            match formula["m_D99EF254"].as_array()?.as_slice() {
                [only] => only.as_f64(),
                _ => None,
            }
        })?;
        Some(ArmsEntry {
            damage: damage as f32,
            speed: of(node, "m_projectileSpeed")?,
            rate: of(node, "m_numShotsPerSecond")?,
            range: of(node, "m_FEC435C6")?,
            falloff: [of(fade, "m_EAD7F104")?, of(fade, "m_157E5BC5")?],
            far: of(fade, "m_72A81154")?,
        })
    })
}

/// `map` : export des entités de la carte ; `robot` : export d'un robot.
pub fn read(name: &str, map: &Path, robot: Option<&Path>) -> Result<RangeFile, String> {
    let (mut robots, start) = places(map)?;
    robots.extend(noted(name));
    Ok(RangeFile {
        format: FORMAT,
        start,
        robots,
        arms: robot.map(arms).transpose()?.flatten(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_constants_of_a_volley_are_read() {
        let value = |value: f32| json!({ "m_value": value });
        let graph = json!({ "m_nodes": [{
            "$id": 1, "$type": VOLLEY,
            "m_projectileSpeed": value(30.0), "m_numShotsPerSecond": value(4.0),
            "m_FEC435C6": value(80.0),
            "m_6396149F": { "m_EAD7F104": value(10.0), "m_157E5BC5": value(20.0),
                            "m_72A81154": value(0.5),
                            "m_modifyHealth": { "m_amount": { "m_expression": { "m_D99EF254": [7.0] } } } },
        }] });
        let expected = ArmsEntry {
            damage: 7.0,
            speed: 30.0,
            rate: 4.0,
            range: 80.0,
            falloff: [10.0, 20.0],
            far: 0.5,
        };
        assert_eq!(volley(&graph), Some(expected));
    }

    #[test]
    fn an_upright_rotation_gives_a_heading() {
        let entity = |y: f32, w: f32| Placed {
            position: Axes {
                x: 1.0,
                y: 2.0,
                z: 3.0,
                w: 0.0,
            },
            rotation: Axes {
                x: 0.0,
                y,
                z: 0.0,
                w,
            },
            settings: Vec::new(),
        };
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let quarter = std::f32::consts::FRAC_PI_2;
        assert!((entity(half, half).spot().yaw - quarter).abs() < 1e-5);
        assert!((entity(-half, half).spot().yaw + quarter).abs() < 1e-5);
    }
}
