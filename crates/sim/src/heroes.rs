// SPDX-License-Identifier: MIT
//! Ce que chaque héros sait faire : son arme, sa course, ses roquettes.
//!
//! Un héros est un jeu de valeurs ([`Kit`]), partagé par le client et le
//! serveur comme le reste de la simulation. Les valeurs écrites ici sont
//! celles de Prométhée : aucune n'est tirée des fichiers d'Overwatch. Celles
//! que le joueur a extraites de son jeu les remplacent au chargement
//! (`abilities.json` du paquet du héros, crate `promethee-kits`).

use std::borrow::Cow;

use crate::abilities::{ABILITY_1, ABILITY_2, Ability, Effect, Field, SLOTS};
use crate::bomb::Bomb;
use crate::combat::{FIRE, ROCKETS, TRAINING_RIFLE, Weapon};
use crate::mover::Mover;
use crate::{CROUCH, Command, SPRINT};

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

/// Capacité ultime : elle se charge en jouant.
#[derive(Clone, Debug, PartialEq)]
pub struct Ultimate {
    pub name: Cow<'static, str>,
    /// Points de charge à réunir.
    pub cost: f32,
    pub effect: UltimateEffect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UltimateEffect {
    Bomb(Bomb),
    Visor(Visor),
}

/// Visée automatique : tant qu'elle dure, chaque balle part vers la cible en
/// vue la plus proche du centre de l'écran, dans un cône.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Visor {
    /// En secondes.
    pub duration: f32,
    /// Durée d'un rechargement pendant ce temps.
    pub reload: f32,
    /// Ouverture du cône, d'un bord à l'autre, en degrés.
    pub angle: f32,
}

impl UltimateEffect {
    pub const fn bomb(self) -> Option<Bomb> {
        match self {
            Self::Bomb(bomb) => Some(bomb),
            Self::Visor(_) => None,
        }
    }

    pub const fn visor(self) -> Option<Visor> {
        match self {
            Self::Visor(visor) => Some(visor),
            Self::Bomb(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Kit {
    /// Points de vie.
    pub health: f32,
    pub weapon: Weapon,
    /// Fiche de déplacement.
    pub mover: Mover,
    /// Facteur de vitesse en course ; `None` : ne court pas.
    pub sprint: Option<f32>,
    pub rockets: Option<Rockets>,
    pub abilities: [Option<Ability>; SLOTS],
    pub ultimate: Option<Ultimate>,
}

/// Héros sans particularité : l'arme d'entraînement.
pub const TRAINING: Kit = Kit {
    health: 200.0,
    weapon: TRAINING_RIFLE,
    mover: Mover::COMMON,
    sprint: None,
    rockets: None,
    abilities: [None, None],
    ultimate: None,
};

/// Soldat 76, version de base.
pub const SOLDIER_76: Kit = Kit {
    health: 200.0,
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
    mover: Mover::COMMON,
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
    abilities: [
        None,
        Some(Ability {
            name: Cow::Borrowed("Champ de soins"),
            button: ABILITY_2,
            charges: 1,
            cooldown: 16.0,
            effect: Effect::Field(Field {
                radius: 4.5,
                duration: 6.0,
                heal: 30.0,
            }),
        }),
    ],
    ultimate: Some(Ultimate {
        name: Cow::Borrowed("Visière"),
        cost: 2000.0,
        effect: UltimateEffect::Visor(Visor {
            duration: 5.0,
            reload: 0.8,
            angle: 40.0,
        }),
    }),
};

/// Tracer, version de base : deux pistolets, un bond et un retour en
/// arrière.
pub const TRACER: Kit = Kit {
    health: 150.0,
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
    mover: Mover {
        run_forward: 6.0,
        run_backward: 5.4,
        run_strafe: 6.0,
        ..Mover::COMMON
    },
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
    ultimate: Some(Ultimate {
        name: Cow::Borrowed("Bombe"),
        cost: 1200.0,
        effect: UltimateEffect::Bomb(Bomb {
            speed: 15.0,
            gravity: 1.0,
            size: 0.2,
            fuse: 1.0,
            stick: 0.0,
            blast: [300.0, 60.0],
            radii: [1.0, 3.0],
        }),
    }),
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

    /// Ce qui multiplie les vitesses de [`Self::mover`] pendant cette commande.
    pub fn boost(&self, command: &Command) -> f32 {
        let factor = self.sprint.filter(|_| self.sprinting(command));
        factor.unwrap_or(1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::WeaponState;

    /// Deux balles par tir : quarante balles font vingt tirs, en une seconde.
    #[test]
    fn two_pistols_empty_their_magazine_twice_as_fast() {
        let dt = 1.0 / 60.0;
        let mut state = WeaponState::full(&TRACER.weapon);
        let mut shots = 0;
        while state.ammo > 0 {
            shots += u32::from(state.step(&TRACER, FIRE, dt, None).bullet);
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
        assert_eq!(SOLDIER_76.boost(&run), 1.5);
        assert_eq!(TRAINING.boost(&run), 1.0);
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
            assert_eq!(SOLDIER_76.boost(&slow), 1.0, "{slow:?}");
        }
    }
}
