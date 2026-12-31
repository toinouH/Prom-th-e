// SPDX-License-Identifier: MIT
//! `abilities.json` : les capacités d'un héros, telles que l'importeur les a
//! reconnues dans le jeu du joueur.
//!
//! Le fichier ne contient que des réglages (distances, durées, charges…) : ce
//! que fait chaque capacité est une brique de `promethee-sim`. Il remplace les
//! valeurs de Prométhée du même héros, champ par champ ; une capacité que
//! l'importeur n'a pas su traduire est listée dans `ignored`, jamais devinée.
//!
//! Le client et le serveur doivent lire les mêmes valeurs : sinon le serveur,
//! qui fait autorité, corrige la prédiction du client.

pub mod range;

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use promethee_sim::abilities::{ABILITY_1, ABILITY_2, Ability, Effect, Field, SLOTS};
use promethee_sim::bomb::Bomb;
use promethee_sim::heroes::{self, Kit, Rockets, Ultimate, UltimateEffect, Visor};
use promethee_sim::mover::Mover;
use serde::{Deserialize, Serialize};

/// Nom du fichier dans le paquet d'un héros.
pub const FILE: &str = "abilities.json";
/// Version du format.
pub const FORMAT: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AbilityFile {
    pub format: u32,
    pub abilities: Vec<AbilityEntry>,
    /// Capacité ultime. Absente : celle de Prométhée, s'il y en a une.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ultimate: Option<UltimateEntry>,
    /// Fiche de déplacement : réglages de [`Mover::FIELDS`], par nom. Ceux qui
    /// manquent restent ceux de Prométhée.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mover: BTreeMap<String, f32>,
    /// Points de vie. Absents : ceux de Prométhée.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<f32>,
    /// Arme. Absente : celle de Prométhée.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon: Option<WeaponEntry>,
    /// Capacités vues mais pas traduites, et pourquoi.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignored: Vec<Ignored>,
}

/// Ce que la fiche d'une arme dit d'elle ; le reste vient de Prométhée.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeaponEntry {
    /// Durée du rechargement, en secondes.
    pub reload: f32,
    pub magazine: u8,
    /// Les dégâts baissent entre ces deux distances, en mètres.
    pub falloff: [f32; 2],
    /// Dégâts d'une balle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ignored {
    pub name: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AbilityEntry {
    pub name: String,
    pub button: Button,
    #[serde(default = "one")]
    pub charges: u8,
    /// Secondes pour regagner une charge.
    pub cooldown: f32,
    pub effect: EffectEntry,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UltimateEntry {
    pub name: String,
    /// Points de charge à réunir.
    pub cost: f32,
    pub effect: UltimateEffectEntry,
}

/// Mètres, secondes, points de dégâts.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum UltimateEffectEntry {
    /// Bombe collante.
    Bomb {
        speed: f32,
        /// Dégâts entiers jusqu'au premier, aucun au-delà du second.
        radii: [f32; 2],
        fuse: f32,
        /// À la cible où elle se colle, puis au centre de l'explosion.
        stick: f32,
        blast: f32,
    },
    /// Visée automatique : durée, rechargement pendant ce temps, et ouverture du
    /// cône en degrés.
    Visor {
        duration: f32,
        reload: f32,
        angle: f32,
    },
}

fn one() -> u8 {
    1
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    /// Maj.
    Ability1,
    /// E.
    Ability2,
    /// Clic droit.
    SecondaryFire,
}

/// Une brique et ses réglages : mètres, secondes, points de dégâts.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum EffectEntry {
    Dash {
        distance: f32,
    },
    Rewind {
        window: f32,
        duration: f32,
    },
    /// Champ de soins posé à ses pieds : points de vie par seconde.
    Field {
        radius: f32,
        duration: f32,
        heal: f32,
    },
    /// Course : part de vitesse en plus (0,5 : moitié plus vite).
    Sprint {
        bonus: f32,
    },
    /// Projectile explosif. La cible touchée de plein fouet prend l'impact et
    /// l'explosion.
    Projectile {
        speed: f32,
        radius: f32,
        impact: f32,
        blast: f32,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum KitError {
    #[error("lecture : {0}")]
    Read(#[from] std::io::Error),
    #[error("JSON : {0}")]
    Json(#[from] serde_json::Error),
    #[error("format {0}, {FORMAT} attendu : réimportez le héros")]
    Format(u32),
    #[error("{ability} : {what} = {value}, entre {low} et {high} attendu")]
    Range {
        ability: String,
        what: &'static str,
        value: f32,
        low: f32,
        high: f32,
    },
    #[error("déplacement : réglage {0} inconnu")]
    Mover(String),
    #[error("{0} : ce bouton ne convient pas à cet effet, ou sert deux fois")]
    Button(String),
}

impl AbilityFile {
    pub fn from_json(text: &str) -> Result<Self, KitError> {
        let file: Self = serde_json::from_str(text)?;
        if file.format != FORMAT {
            return Err(KitError::Format(file.format));
        }
        Ok(file)
    }

    pub fn to_json(&self) -> Result<String, KitError> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// `base`, avec les capacités de ce fichier à la place des siennes.
    pub fn apply(&self, base: &Kit) -> Result<Kit, KitError> {
        let mut kit = Kit {
            abilities: [const { None }; SLOTS],
            ..base.clone()
        };
        for (name, value) in &self.mover {
            let known = Mover::FIELDS.iter().find(|(field, ..)| field == name);
            let known = known.zip(kit.mover.field(name));
            let ((what, low, high), field) = known.ok_or_else(|| KitError::Mover(name.clone()))?;
            within("déplacement", what, *value, *low, *high)?;
            *field = *value;
        }
        if let Some(health) = self.health {
            within("points de vie", "total", health, 1.0, 5000.0)?;
            kit.health = health;
        }
        if let Some(entry) = &self.weapon {
            let [near, far] = entry.falloff;
            within("arme", "rechargement", entry.reload, 0.0, 10.0)?;
            within("arme", "chargeur", f32::from(entry.magazine), 1.0, 250.0)?;
            within("arme", "début de l'atténuation", near, 0.0, 500.0)?;
            within("arme", "fin de l'atténuation", far, near + 0.1, 1000.0)?;
            kit.weapon.reload = entry.reload;
            kit.weapon.magazine = entry.magazine;
            kit.weapon.falloff = entry.falloff;
            if let Some(damage) = entry.damage {
                within("arme", "dégâts", damage, 0.1, 1000.0)?;
                // Deux pistolets tirent ensemble : un seul coup pour nous.
                kit.weapon.damage = damage * f32::from(kit.weapon.rounds);
            }
        }
        if let Some(entry) = &self.ultimate {
            kit.ultimate = Some(entry.apply(base)?);
        }
        let mut buttons = Vec::new();
        for entry in &self.abilities {
            entry.check()?;
            let button = entry.button;
            let wrong = || KitError::Button(entry.name.clone());
            if buttons.contains(&button) {
                return Err(wrong());
            }
            buttons.push(button);
            let effect = match entry.effect {
                EffectEntry::Dash { distance } => Effect::Dash { distance },
                EffectEntry::Rewind { window, duration } => Effect::Rewind { window, duration },
                EffectEntry::Field {
                    radius,
                    duration,
                    heal,
                } => Effect::Field(Field {
                    radius,
                    duration,
                    heal,
                }),
                EffectEntry::Sprint { bonus } if button == Button::Ability1 => {
                    kit.sprint = Some(1.0 + bonus);
                    continue;
                }
                EffectEntry::Projectile {
                    speed,
                    radius,
                    impact,
                    blast,
                } if button == Button::SecondaryFire => {
                    // Ce que l'extraction ne dit pas reste celui de Prométhée.
                    let known = base.rockets.as_ref();
                    let edge = known.map_or(1.0 / 3.0, |r| r.blast[1] / r.blast[0]);
                    kit.rockets = Some(Rockets {
                        name: Cow::Owned(entry.name.clone()),
                        direct: impact + blast,
                        blast: [blast, blast * edge],
                        radius,
                        speed,
                        range: known.map_or(90.0, |r| r.range),
                        cooldown: entry.cooldown,
                    });
                    continue;
                }
                _ => return Err(wrong()),
            };
            let (slot, button) = match button {
                Button::Ability1 => (0, ABILITY_1),
                Button::Ability2 => (1, ABILITY_2),
                Button::SecondaryFire => return Err(wrong()),
            };
            kit.abilities[slot] = Some(Ability {
                name: Cow::Owned(entry.name.clone()),
                button,
                charges: entry.charges,
                cooldown: entry.cooldown,
                effect,
            });
        }
        Ok(kit)
    }
}

impl UltimateEntry {
    fn apply(&self, base: &Kit) -> Result<Ultimate, KitError> {
        let within = |what, value, low, high| within(&self.name, what, value, low, high);
        within("charge", self.cost, 1.0, 100_000.0)?;
        let effect = match self.effect {
            UltimateEffectEntry::Visor {
                duration,
                reload,
                angle,
            } => {
                within("durée", duration, 0.1, 60.0)?;
                within("rechargement", reload, 0.0, 10.0)?;
                within("angle", angle, 1.0, 180.0)?;
                UltimateEffect::Visor(Visor {
                    duration,
                    reload,
                    angle,
                })
            }
            UltimateEffectEntry::Bomb {
                speed,
                radii: [near, far],
                fuse,
                stick,
                blast,
            } => {
                within("vitesse", speed, 1.0, 500.0)?;
                within("rayon", far, 0.1, 50.0)?;
                within("rayon intérieur", near, 0.0, far)?;
                within("délai", fuse, 0.0, 30.0)?;
                within("dégâts collée", stick, 0.0, 2000.0)?;
                within("explosion", blast, 0.0, 2000.0)?;
                // Ce que l'extraction ne dit pas reste celui de Prométhée.
                let known = base.ultimate.as_ref();
                let known = known.and_then(|known| known.effect.bomb());
                let (gravity, size, edge) = known.map_or((1.0, 0.2, 0.2), |bomb| {
                    (bomb.gravity, bomb.size, bomb.blast[1] / bomb.blast[0])
                });
                UltimateEffect::Bomb(Bomb {
                    speed,
                    gravity,
                    size,
                    fuse,
                    stick,
                    blast: [blast, blast * edge],
                    radii: [near, far],
                })
            }
        };
        Ok(Ultimate {
            name: Cow::Owned(self.name.clone()),
            cost: self.cost,
            effect,
        })
    }
}

fn within(
    ability: &str,
    what: &'static str,
    value: f32,
    low: f32,
    high: f32,
) -> Result<(), KitError> {
    // Un NaN n'est dans aucun intervalle.
    if (low..=high).contains(&value) {
        return Ok(());
    }
    Err(KitError::Range {
        ability: ability.to_owned(),
        what,
        value,
        low,
        high,
    })
}

impl AbilityEntry {
    fn check(&self) -> Result<(), KitError> {
        let within = |what, value, low, high| within(&self.name, what, value, low, high);
        within("charges", f32::from(self.charges), 1.0, 10.0)?;
        within("recharge", self.cooldown, 0.0, 300.0)?;
        match self.effect {
            EffectEntry::Dash { distance } => within("distance", distance, 0.1, 50.0),
            EffectEntry::Rewind { window, duration } => {
                within("durée remontée", window, 0.1, 30.0)?;
                within("durée", duration, 0.01, 10.0)
            }
            EffectEntry::Field {
                radius,
                duration,
                heal,
            } => {
                within("rayon", radius, 0.1, 50.0)?;
                within("durée", duration, 0.1, 60.0)?;
                within("soins par seconde", heal, 0.0, 1000.0)
            }
            EffectEntry::Sprint { bonus } => within("vitesse en plus", bonus, 0.0, 5.0),
            EffectEntry::Projectile {
                speed,
                radius,
                impact,
                blast,
            } => {
                within("vitesse", speed, 1.0, 500.0)?;
                within("rayon", radius, 0.1, 50.0)?;
                within("impact", impact, 0.0, 2000.0)?;
                within("explosion", blast, 0.0, 2000.0)
            }
        }
    }
}

/// Kit du héros `name`, avec les capacités extraites que contient `folder`
/// (son paquet). Fichier absent : les valeurs de Prométhée. Illisible : aussi,
/// avec l'erreur à montrer.
pub fn load(folder: &Path, name: &str) -> (Arc<Kit>, Option<KitError>) {
    let base = heroes::kit(name);
    let read = match std::fs::read_to_string(folder.join(FILE)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (Arc::new(base.clone()), None);
        }
        read => read.map_err(KitError::from),
    };
    let kit = read
        .and_then(|text| AbilityFile::from_json(&text))
        .and_then(|file| file.apply(base));
    match kit {
        Ok(kit) => (Arc::new(kit), None),
        Err(error) => (Arc::new(base.clone()), Some(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRACER: &str = r#"{
        "format": 1,
        "abilities": [
            { "name": "Saut", "button": "ability1", "charges": 2, "cooldown": 4.0,
              "effect": { "type": "dash", "distance": 5.0 } },
            { "name": "Repli", "button": "ability2", "cooldown": 9.0,
              "effect": { "type": "rewind", "window": 2.0, "duration": 0.5 } }
        ],
        "health": 120.0,
        "weapon": { "reload": 2.0, "magazine": 12, "falloff": [5.0, 9.0], "damage": 4.0 },
        "ultimate": { "name": "Paquet", "cost": 900.0,
            "effect": { "type": "bomb", "speed": 12.0, "radii": [1.5, 5.0], "fuse": 2.0,
                        "stick": 3.0, "blast": 200.0 } },
        "ignored": [{ "name": "Autre", "reason": "inconnue" }]
    }"#;

    #[test]
    fn a_movement_sheet_replaces_only_what_it_names() {
        let file = |name: &str, value: f32| AbilityFile {
            format: FORMAT,
            abilities: Vec::new(),
            ultimate: None,
            health: None,
            weapon: None,
            mover: [(name.to_owned(), value)].into(),
            ignored: Vec::new(),
        };
        let kit = file("jump", 7.5).apply(&heroes::TRACER).unwrap();
        let expected = Mover {
            jump: 7.5,
            ..heroes::TRACER.mover
        };
        assert_eq!(kit.mover, expected);
        assert!(file("jump", f32::NAN).apply(&heroes::TRACER).is_err());
        assert!(file("jump", 900.0).apply(&heroes::TRACER).is_err());
        assert!(file("saut", 6.0).apply(&heroes::TRACER).is_err());
    }

    #[test]
    fn extracted_values_replace_ours() {
        let file = AbilityFile::from_json(TRACER).unwrap();
        assert_eq!(
            AbilityFile::from_json(&file.to_json().unwrap()).unwrap(),
            file
        );
        let base = heroes::kit("tracer");
        let kit = file.apply(base).unwrap();
        // Deux pistolets.
        assert_eq!(kit.weapon.damage, 8.0);
        let [Some(dash), Some(rewind)] = &kit.abilities else {
            panic!("{:?}", kit.abilities);
        };
        assert_eq!((dash.charges, dash.button), (2, ABILITY_1));
        assert_eq!(dash.effect, Effect::Dash { distance: 5.0 });
        assert_eq!((rewind.charges, rewind.cooldown), (1, 9.0));
        assert_eq!((kit.health, kit.weapon.magazine), (120.0, 12));
        let ultimate = kit.ultimate.unwrap();
        assert_eq!((&*ultimate.name, ultimate.cost), ("Paquet", 900.0));
        let bomb = ultimate.effect.bomb().unwrap();
        assert_eq!(
            (bomb.fuse, bomb.radii, bomb.blast[0]),
            (2.0, [1.5, 5.0], 200.0)
        );
        // Fiche sans ultime : celle de Prométhée.
        let without = AbilityFile {
            ultimate: None,
            ..file
        };
        assert_eq!(without.apply(base).unwrap().ultimate, base.ultimate);
    }

    #[test]
    fn a_soldier_keeps_his_places() {
        let json = r#"{ "format": 1, "abilities": [
            { "name": "Course", "button": "ability1", "cooldown": 0.3,
              "effect": { "type": "sprint", "bonus": 0.4 } },
            { "name": "Salve", "button": "secondary_fire", "cooldown": 6.0,
              "effect": { "type": "projectile", "speed": 30.0, "radius": 2.0,
                          "impact": 10.0, "blast": 60.0 } } ] }"#;
        let base = heroes::kit("soldier-76");
        let kit = AbilityFile::from_json(json).unwrap().apply(base).unwrap();
        assert_eq!(kit.sprint, Some(1.4));
        let rockets = kit.rockets.unwrap();
        assert_eq!((rockets.direct, rockets.blast[0]), (70.0, 60.0));
        assert_eq!(rockets.range, base.rockets.as_ref().unwrap().range);
        assert_eq!(kit.abilities, [None, None]);
    }

    #[test]
    fn absurd_values_are_refused() {
        let base = heroes::kit("tracer");
        for (from, to) in [
            ("5.0 }", "-5.0 }"),
            ("5.0 }", "1e30 }"),
            ("\"charges\": 2", "\"charges\": 0"),
            ("\"window\": 2.0", "\"window\": 1e9"),
            ("ability2", "ability1"),
            ("ability2", "secondary_fire"),
        ] {
            assert!(TRACER.contains(from));
            let file = AbilityFile::from_json(&TRACER.replacen(from, to, 1)).unwrap();
            assert!(file.apply(base).is_err(), "{from} → {to}");
        }
        assert!(AbilityFile::from_json(&TRACER.replace("dash", "fly")).is_err());
        assert!(matches!(
            AbilityFile::from_json(&TRACER.replace("\"format\": 1", "\"format\": 2")),
            Err(KitError::Format(2))
        ));
    }

    #[test]
    fn a_missing_file_leaves_our_values() {
        let nowhere = Path::new("dossier-qui-n-existe-pas");
        let (kit, error) = load(nowhere, "tracer");
        assert!(error.is_none());
        assert_eq!(*kit, *heroes::kit("tracer"));
    }
}
