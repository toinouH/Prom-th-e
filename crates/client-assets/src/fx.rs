// SPDX-License-Identifier: MIT
//! `fx.json` : effets visuels des capacités d'un héros, tels que l'importeur
//! les a traduits du jeu du joueur.
//!
//! Un effet est une pile de couches additives. L'image d'une couche a toute sa
//! vie de gauche à droite : [`FRAMES`] vignettes pour une particule, un dégradé
//! continu pour un ruban, de sa tête à sa queue. Couleur et opacité y sont déjà.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Nom du fichier dans le paquet d'un héros.
pub const FILE: &str = "fx.json";
/// Dossier des images dans le paquet.
pub const FOLDER: &str = "fx";
pub const FORMAT: u32 = 1;
/// Vignettes de l'image d'une particule.
pub const FRAMES: usize = 8;
/// Particules d'une couche, au plus.
pub const MOST: f32 = 200.0;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FxFile {
    pub format: u32,
    /// Par capacité : `ability1`, `ability2`.
    pub abilities: BTreeMap<String, Fx>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Fx {
    /// Quand la capacité part, là où est le joueur.
    pub start: Vec<Layer>,
    /// Le long d'un bond.
    pub trail: Vec<Layer>,
    /// Quand elle finit.
    pub end: Vec<Layer>,
}

/// Valeur tirée au hasard entre `0` et `0 + 1`.
pub type Spread = [f32; 2];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    /// Image DDS, dans [`FOLDER`].
    pub image: String,
    /// Secondes avant la première naissance, et pendant combien de temps il en
    /// vient.
    pub start: f32,
    pub emit: f32,
    /// Au-dessus des pieds, en mètres.
    pub height: f32,
    /// Vie d'une particule, ou d'un point du ruban, en secondes.
    pub life: Spread,
    /// Côté d'une particule, ou largeur du ruban, en mètres.
    pub size: Spread,
    /// Taille au cours de la vie, en part de `size`.
    pub growth: [f32; FRAMES],
    pub shape: Shape,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Shape {
    Ribbon,
    Sprite {
        /// Naissances d'un coup, puis par seconde tant que dure `emit`.
        count: Spread,
        rate: f32,
        /// En m/s, selon `aim` (`y` : en haut) ou, sans lui, vers l'extérieur ;
        /// négative : vers le centre.
        speed: Spread,
        aim: Option<[f32; 3]>,
        /// Angle de départ au hasard.
        spin: bool,
        /// Angle parcouru pendant sa vie, en radians.
        turn: f32,
        /// Zone de naissance autour du centre, en mètres : rayon, puis hauteur.
        radius: f32,
        tall: Spread,
        /// Naît tout le long d'un bond, et non à son départ.
        along: bool,
    },
}

impl FxFile {
    /// Lit et vérifie un fichier : il vient d'un paquet, pas de nous.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let file: Self = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if file.format != FORMAT {
            return Err(format!("format {}, {FORMAT} attendu", file.format));
        }
        for fx in file.abilities.values() {
            for layer in fx.start.iter().chain(&fx.trail).chain(&fx.end) {
                layer.check()?;
            }
        }
        Ok(file)
    }

    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|e| e.to_string())
    }
}

impl Layer {
    pub fn check(&self) -> Result<(), String> {
        let within = |what: &str, value: f32, low: f32, high: f32| {
            if (low..=high).contains(&value) {
                return Ok(());
            }
            Err(format!("{} : {what} = {value}", self.image))
        };
        let name = self.image.strip_suffix(".dds").unwrap_or_default();
        if name.is_empty()
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        {
            return Err(format!("nom d'image refusé : {}", self.image));
        }
        within("départ", self.start, 0.0, 10.0)?;
        within("émission", self.emit, 0.0, 10.0)?;
        within("hauteur", self.height, -5.0, 5.0)?;
        within("vie", self.life[0], 0.001, 10.0)?;
        within("vie", self.life[0] + self.life[1], 0.001, 10.0)?;
        within("taille", self.size[0], 0.0, 100.0)?;
        within("taille", self.size[0] + self.size[1], 0.0, 100.0)?;
        for size in self.growth {
            within("croissance", size, 0.0, 100.0)?;
        }
        if let Shape::Sprite {
            count,
            rate,
            speed,
            turn,
            radius,
            tall,
            aim,
            ..
        } = &self.shape
        {
            within("nombre", count[0], 0.0, MOST)?;
            within("nombre", count[0] + count[1], 0.0, MOST)?;
            within("cadence", *rate, 0.0, 1000.0)?;
            within("vitesse", speed[0], -100.0, 100.0)?;
            within("vitesse", speed[0] + speed[1], -100.0, 100.0)?;
            within("angle", *turn, -100.0, 100.0)?;
            within("hauteur", tall[0], -20.0, 20.0)?;
            within("hauteur", tall[0] + tall[1], -20.0, 20.0)?;
            within("rayon", *radius, 0.0, 20.0)?;
            for part in aim.iter().flatten() {
                within("direction", *part, -1.0, 1.0)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_checked() {
        let layer = Layer {
            image: "ability1_0.dds".to_owned(),
            start: 0.0,
            emit: 0.3,
            height: 1.0,
            life: [0.4, 0.0],
            size: [0.2, 0.0],
            growth: [1.0; FRAMES],
            shape: Shape::Ribbon,
        };
        let file = |layer: Layer| {
            let fx = Fx {
                trail: vec![layer],
                ..Fx::default()
            };
            let abilities = [("ability1".to_owned(), fx)].into();
            FxFile {
                format: FORMAT,
                abilities,
            }
        };
        let read = |file: &FxFile| FxFile::from_json(&file.to_json().unwrap());
        assert_eq!(read(&file(layer.clone())), Ok(file(layer.clone())));
        for bad in [
            Layer {
                image: "../model.dds".to_owned(),
                ..layer.clone()
            },
            Layer {
                life: [0.0, 0.0],
                ..layer.clone()
            },
            Layer {
                size: [1e9, 0.0],
                ..layer
            },
        ] {
            assert!(read(&file(bad)).is_err());
        }
    }
}
