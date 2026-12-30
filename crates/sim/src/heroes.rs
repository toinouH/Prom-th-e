// SPDX-License-Identifier: MIT
//! Ce que chaque héros sait faire : son arme, sa course, ses roquettes.
//!
//! Un héros est un jeu de valeurs ([`Kit`]), partagé par le client et le
//! serveur comme le reste de la simulation. Les valeurs écrites ici sont
//! celles de Prométhée : aucune n'est tirée des fichiers d'Overwatch. Celles
//! que le joueur a extraites de son jeu les remplacent au chargement
//! (`abilities.json` du paquet du héros, crate `promethee-kits`).

use std::borrow::Cow;

use crate::abilities::{ABILITY_1, ABILITY_2, Ability, Effect, SLOTS};
use crate::combat::{FIRE, ROCKETS, TRAINING_RIFLE, Weapon};
use crate::{CROUCH, Command, MOVE_SPEED, SPRINT};

/// Roquettes : un projectile qui vole droit et explose au premier obstacle.
#[derive(Clone, Debug, PartialEq)]
pub struct Rockets {
    pub name: Cow<'static, str>,
    /// Dégâts à la cible touchée de plein fouet.
    pub direct: f32,
    /// Dégâts de l'explosion, à son centre et à son bord.
    pub blast: [f32; 2],
    /// Rayon de l'explosion, en mètres.
    pub radius: f32,
    /// Vitesse, en m/s.
    pub speed: f32,
    /// Distance parcourue au plus, en mètres.
    pub range: f32,
    /// Secondes entre deux tirs.
    pub cooldown: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Kit {
    pub weapon: Weapon,
    /// Vitesse au sol, en m/s.
    pub pace: f32,
    /// La même en reculant.
    pub retreat: f32,
    /// Facteur de vitesse en course ; `None` : ne court pas.
    pub sprint: Option<f32>,
    pub rockets: Option<Rockets>,
    pub abilities: [Option<Ability>; SLOTS],
}

/// Héros sans particularité : l'arme d'entraînement.
pub const TRAINING: Kit = Kit {
    weapon: TRAINING_RIFLE,
    pace: MOVE_SPEED,
    retreat: MOVE_SPEED * 0.9,
    sprint: None,
    rockets: None,
    abilities: [None, None],
};

/// Soldat 76, version de base.
pub const SOLDIER_76: Kit = Kit {
    weapon: Weapon {
        name: "Fusil à impulsions",
        rounds: 1,
        damage: 18.0,
        head: 2.0,
        interval: 0.11,
        magazine: 28,
        reload: 1.4,
        range: 200.0,
        falloff: [30.0, 55.0],
        far: 0.5,
    },
    pace: MOVE_SPEED,
    retreat: MOVE_SPEED * 0.9,
    sprint: Some(1.5),
    rockets: Some(Rockets {
        name: Cow::Borrowed("Roquettes"),
        direct: 110.0,
        blast: [75.0, 25.0],
        radius: 3.0,
        speed: 45.0,
        range: 90.0,
        cooldown: 7.0,
    }),
    abilities: [None, None],
};

/// Tracer, version de base : deux pistolets, un bond et un retour en
/// arrière.
pub const TRACER: Kit = Kit {
    weapon: Weapon {
        name: "Pistolets à impulsions",
        rounds: 2,
        damage: 12.0,
        head: 2.0,
        interval: 0.05,
        magazine: 40,
        reload: 1.0,
        range: 100.0,
        falloff: [10.0, 20.0],
        far: 0.3,
    },
    pace: 6.0,
    retreat: 5.4,
    sprint: None,
    rockets: None,
    abilities: [
        Some(Ability {
            name: Cow::Borrowed("Bond"),
            button: ABILITY_1,
            charges: 3,
            cooldown: 3.0,
            effect: Effect::Dash { distance: 7.0 },
        }),
        Some(Ability {
            name: Cow::Borrowed("Retour"),
            button: ABILITY_2,
            charges: 1,
            cooldown: 12.0,
            effect: Effect::Rewind {
                window: 3.0,
                duration: 1.0,
            },
        }),
    ],
};

/// Kit du héros `name` (nom de paquet) ; inconnu : [`TRAINING`].
pub fn kit(name: &str) -> &'static Kit {
    match name {
        "soldier-76" => &SOLDIER_76,
        "tracer" => &TRACER,
        _ => &TRAINING,
    }
}

impl Kit {
    /// Le héros court pendant cette commande : vers l'avant, debout et
    /// sans tirer.
    pub fn sprinting(&self, command: &Command) -> bool {
        self.sprint.is_some()
            && command.buttons & SPRINT != 0
            && command.buttons & (FIRE | ROCKETS | CROUCH) == 0
            && command.forward > 0
    }

    /// Vitesse au sol pendant cette commande, en m/s.
    pub fn speed(&self, command: &Command) -> f32 {
        match self.sprint {
            Some(factor) if self.sprinting(command) => self.pace * factor,
            _ if command.forward < 0 => self.retreat,
            _ => self.pace,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::WeaponState;

    #[test]
    fn walking_back_is_slower() {
        let speed = |forward, right| {
            TRACER.speed(&Command {
                forward,
                right,
                ..Command::default()
            })
        };
        assert_eq!([speed(127, 0), speed(0, 127), speed(127, 127)], [6.0; 3]);
        assert_eq!([speed(-127, 0), speed(-127, 127)], [5.4; 2]);
    }

    /// Deux balles par tir : quarante balles font vingt tirs, en une seconde.
    #[test]
    fn two_pistols_empty_their_magazine_twice_as_fast() {
        let dt = 1.0 / 60.0;
        let mut state = WeaponState::full(&TRACER.weapon);
        let mut shots = 0;
        while state.ammo > 0 {
            shots += u32::from(state.step(&TRACER, FIRE, dt).bullet);
        }
        assert_eq!(shots, 20);
    }

    #[test]
    fn only_a_soldier_running_forward_sprints() {
        let run = Command {
            forward: 127,
            buttons: SPRINT,
            ..Command::default()
        };
        assert_eq!(SOLDIER_76.speed(&run), MOVE_SPEED * 1.5);
        assert_eq!(TRAINING.speed(&run), MOVE_SPEED);
        for slow in [
            Command {
                forward: -127,
                ..run
            },
            Command {
                forward: 0,
                right: 127,
                ..run
            },
            Command {
                buttons: SPRINT | FIRE,
                ..run
            },
            Command {
                buttons: SPRINT | CROUCH,
                ..run
            },
            Command { buttons: 0, ..run },
        ] {
            assert!(!SOLDIER_76.sprinting(&slow), "{slow:?}");
            assert!(SOLDIER_76.speed(&slow) <= MOVE_SPEED, "{slow:?}");
        }
    }
}
