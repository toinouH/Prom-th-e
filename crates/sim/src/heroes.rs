// SPDX-License-Identifier: MIT
//! Ce que chaque héros sait faire : son arme, sa course, ses roquettes.
//!
//! Un héros est un jeu de valeurs ([`Kit`]), partagé par le client et le
//! serveur comme le reste de la simulation. Les valeurs sont celles de
//! Prométhée : aucune n'est tirée des fichiers d'Overwatch.

use crate::combat::{FIRE, ROCKETS, TRAINING_RIFLE, Weapon};
use crate::{CROUCH, Command, MOVE_SPEED, SPRINT};

/// Roquettes : un projectile qui vole droit et explose au premier obstacle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rockets {
    pub name: &'static str,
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Kit {
    pub weapon: Weapon,
    /// Facteur de vitesse en course ; `None` : ne court pas.
    pub sprint: Option<f32>,
    pub rockets: Option<Rockets>,
}

/// Héros sans particularité : l'arme d'entraînement.
pub const TRAINING: Kit = Kit {
    weapon: TRAINING_RIFLE,
    sprint: None,
    rockets: None,
};

/// Soldat 76, version de base.
pub const SOLDIER_76: Kit = Kit {
    weapon: Weapon {
        name: "Fusil à impulsions",
        damage: 18.0,
        head: 2.0,
        interval: 0.11,
        magazine: 28,
        reload: 1.4,
        range: 200.0,
        falloff: [30.0, 55.0],
        far: 0.5,
    },
    sprint: Some(1.5),
    rockets: Some(Rockets {
        name: "Roquettes",
        direct: 110.0,
        blast: [75.0, 25.0],
        radius: 3.0,
        speed: 45.0,
        range: 90.0,
        cooldown: 7.0,
    }),
};

/// Kit du héros `name` (nom de paquet) ; inconnu : [`TRAINING`].
pub fn kit(name: &str) -> &'static Kit {
    match name {
        "soldier-76" => &SOLDIER_76,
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
            Some(factor) if self.sprinting(command) => MOVE_SPEED * factor,
            _ => MOVE_SPEED,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            assert_eq!(SOLDIER_76.speed(&slow), MOVE_SPEED, "{slow:?}");
        }
    }
}
