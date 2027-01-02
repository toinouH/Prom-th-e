// SPDX-License-Identifier: MIT
//! `range.json` : où sont les robots d'une carte et où l'on y apparaît, tels que
//! l'importeur les a lus dans le jeu du joueur.

use std::path::Path;

use promethee_sim::arena::{Arena, Bolts, MAX_BOTS, Place};
use promethee_sim::collision::CollisionMesh;
use serde::{Deserialize, Serialize};

use crate::{KitError, within};

/// Nom du fichier dans le paquet d'une carte.
pub const FILE: &str = "range.json";
/// Version du format.
pub const FORMAT: u32 = 1;
/// Coordonnée la plus grande qu'on accepte, en mètres.
const FAR: f32 = 10_000.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RangeFile {
    pub format: u32,
    /// Où le joueur apparaît.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<Spot>,
    pub robots: Vec<Spot>,
    /// Arme des robots armés.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arms: Option<ArmsEntry>,
}

/// Une place : mètres et radians.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spot {
    pub position: [f32; 3],
    pub yaw: f32,
    /// Un robot qui tire, droit devant lui.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fires: bool,
    /// Un robot qui reste sur place.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub still: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArmsEntry {
    pub damage: f32,
    pub speed: f32,
    /// Balles par seconde.
    pub rate: f32,
    pub range: f32,
    pub falloff: [f32; 2],
    /// Part des dégâts qui reste au loin.
    pub far: f32,
}

impl RangeFile {
    pub fn from_json(text: &str) -> Result<Self, KitError> {
        let file: Self = serde_json::from_str(text)?;
        if file.format != FORMAT {
            return Err(KitError::Format(file.format));
        }
        for spot in file.robots.iter().chain(&file.start) {
            for value in spot.position {
                within("place", "position", value, -FAR, FAR)?;
            }
            within("place", "orientation", spot.yaw, -10.0, 10.0)?;
        }
        within(
            "robots",
            "nombre",
            file.robots.len() as f32,
            0.0,
            MAX_BOTS as f32,
        )?;
        if let Some(arms) = &file.arms {
            let within = |what, value, low, high| within("arme des robots", what, value, low, high);
            within("dégâts", arms.damage, 0.0, 1000.0)?;
            within("vitesse", arms.speed, 1.0, 1000.0)?;
            within("cadence", arms.rate, 0.1, 50.0)?;
            within("portée", arms.range, 1.0, 1000.0)?;
            within("début de l'atténuation", arms.falloff[0], 0.0, 1000.0)?;
            let near = arms.falloff[0] + 0.1;
            within("fin de l'atténuation", arms.falloff[1], near, 2000.0)?;
            within("dégâts au loin", arms.far, 0.0, 1.0)?;
        }
        Ok(file)
    }

    pub fn to_json(&self) -> Result<String, KitError> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Fichier du paquet `folder` d'une carte ; `None` : elle n'en a pas.
    pub fn load(folder: &Path) -> Result<Option<Self>, KitError> {
        match std::fs::read_to_string(folder.join(FILE)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            read => Self::from_json(&read?).map(Some),
        }
    }

    /// Les robots, à leur place.
    pub fn arena(&self, world: Option<&CollisionMesh>) -> Arena {
        let place = |spot: &Spot| Place {
            position: spot.position,
            yaw: spot.yaw,
            fires: spot.fires,
            still: spot.still,
        };
        let places: Vec<_> = self.robots.iter().map(place).collect();
        let arms = self.arms.map(|arms| Bolts {
            damage: arms.damage,
            speed: arms.speed,
            interval: 1.0 / arms.rate,
            range: arms.range,
            falloff: arms.falloff,
            far: arms.far,
        });
        Arena::placed(&places, arms, world)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn robots_stand_where_the_file_says() {
        let text = r#"{ "format": 1, "robots": [{ "position": [1.0, 2.0, 3.0], "yaw": 0.5 }] }"#;
        let file = RangeFile::from_json(text).unwrap();
        let arena = file.arena(None);
        assert_eq!(arena.bots[0].state.position, [1.0, 2.0, 3.0]);
        assert_eq!(
            RangeFile::from_json(&file.to_json().unwrap()).unwrap(),
            file
        );
        assert!(RangeFile::from_json(&text.replace("1.0", "1e9")).is_err());
    }
}
