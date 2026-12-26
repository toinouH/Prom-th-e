// SPDX-License-Identifier: MIT
//! Joueur local : prédiction et réconciliation.
//!
//! - **Prédiction** : à chaque pas de simulation, une commande est construite
//!   et appliquée tout de suite avec `promethee_sim` (la même fonction que le
//!   serveur), puis envoyée au serveur.
//! - **Réconciliation** : quand le serveur dit « j'ai traité jusqu'à la
//!   commande N, tu es ici », on compare avec notre prédiction pour N ; en cas
//!   d'écart, on repart de l'état du serveur et on rejoue les commandes
//!   suivantes (au plus [`MAX_REPLAY`]). L'écart affiché est résorbé en douceur.
//! - **Hors ligne**, la prédiction fait foi.

use std::collections::VecDeque;

use client_net::game::{Command, EntityId, PlayerState};
use glam::Vec3;
use promethee_sim::combat::{FIRE, RELOAD, TRAINING_RIFLE, WeaponState};
use promethee_sim::{DESCEND, JUMP, step_in};

/// Commandes gardées pour rejouer après une correction.
pub const MAX_REPLAY: usize = 128;
/// Écart (m) au-delà duquel on corrige la prédiction.
pub const TOLERANCE: f32 = 0.01;
/// Vitesse de résorption de l'écart affiché (par seconde).
pub const SMOOTHING: f32 = 12.0;
/// Entrées du joueur, mises à jour à chaque image.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct PlayerInput {
    pub forward: i8,
    pub right: i8,
    pub jump: bool,
    /// Descendre en vol (Maj gauche).
    pub descend: bool,
    /// Double appui sur Espace : bascule le vol.
    pub toggle_fly: bool,
    pub fire: bool,
    pub reload: bool,
    /// Instant du serveur affiché ([`Command::seen`]).
    pub seen: u32,
    pub yaw: f32,
    pub pitch: f32,
    pub captured: bool,
}

/// Changement de vol pendant un pas de prédiction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flight {
    Started,
    Stopped,
    /// Posé au sol : le vol s'arrête de lui-même.
    Landed,
}

/// Résultat d'un pas de prédiction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Prediction {
    /// Commande à envoyer.
    pub command: Command,
    pub flight: Option<Flight>,
    /// Une balle est partie, depuis [`LocalPlayer::predicted`].
    pub fired: bool,
}

/// Joueur local et sa prédiction.
#[derive(Debug)]
pub struct LocalPlayer {
    /// Entité qui le représente sur le serveur, une fois connue.
    pub id: Option<EntityId>,
    /// État prédit au dernier pas, et celui d'avant (pour l'interpolation).
    pub predicted: PlayerState,
    pub previous: PlayerState,
    /// Commandes envoyées et état prédit juste après chacune.
    pub history: VecDeque<(Command, PlayerState, Option<WeaponState>)>,
    /// Arme prédite ; `None` : sans arme (serveur qui n'en gère pas).
    pub weapon: Option<WeaponState>,
    pub next_sequence: u32,
    /// Écart d'affichage restant après une correction.
    pub correction: Vec3,
    /// Corrections faites (journal et tests).
    pub corrections: u32,
    /// Géométrie de collision, s'il y en a une.
    pub world: Option<std::sync::Arc<promethee_sim::collision::CollisionMesh>>,
    /// Vol libre (double Espace, hors ligne).
    pub flying: bool,
    /// Face à un serveur : pas de vol (le serveur ne le connaît pas).
    pub online: bool,
}

impl Default for LocalPlayer {
    fn default() -> Self {
        let start = PlayerState::at([0.0, 0.0, 0.0]);
        Self {
            id: None,
            predicted: start,
            previous: start,
            history: VecDeque::new(),
            weapon: None,
            next_sequence: 1,
            correction: Vec3::ZERO,
            corrections: 0,
            world: None,
            flying: false,
            online: false,
        }
    }
}

impl LocalPlayer {
    /// Un pas de prédiction.
    pub fn predict(&mut self, input: &PlayerInput, dt: f32) -> Prediction {
        let mut flight = None;
        let command = Command {
            sequence: self.next_sequence,
            forward: input.forward,
            right: input.right,
            buttons: [
                (input.jump, JUMP),
                (input.descend, DESCEND),
                (input.fire, FIRE),
                (input.reload, RELOAD),
            ]
            .into_iter()
            .fold(0, |all, (on, bit)| if on { all | bit } else { all }),
            yaw: input.yaw,
            pitch: input.pitch,
            seen: input.seen,
        };
        self.next_sequence = self.next_sequence.wrapping_add(1);
        self.previous = self.predicted;
        // Le vol n'existe que hors ligne, dans une carte : le serveur ne le
        // connaît pas.
        if input.toggle_fly && self.world.is_some() && !self.online {
            self.flying = !self.flying;
            flight = Some(if self.flying {
                Flight::Started
            } else {
                Flight::Stopped
            });
        }
        self.predicted = match (&self.world, self.flying) {
            (Some(world), true) => {
                let (next, landed) = promethee_sim::step_fly(&self.predicted, &command, dt, world);
                if landed {
                    self.flying = false;
                    flight = Some(Flight::Landed);
                }
                next
            }
            _ => step_in(&self.predicted, &command, dt, self.world.as_deref()),
        };
        let fired = self
            .weapon
            .as_mut()
            .is_some_and(|w| w.advance(&TRAINING_RIFLE, command.buttons, dt));
        self.history
            .push_back((command, self.predicted, self.weapon));
        while self.history.len() > MAX_REPLAY {
            self.history.pop_front();
        }
        Prediction {
            command,
            flight,
            fired,
        }
    }

    /// Le serveur a traité jusqu'à `acknowledged` et nous place en `server`.
    /// Renvoie `true` s'il a fallu corriger.
    pub fn reconcile(
        &mut self,
        acknowledged: u32,
        server: &PlayerState,
        weapon: Option<WeaponState>,
        dt: f32,
    ) -> bool {
        // Première arme annoncée, ou plus d'arme.
        if weapon.is_none() || self.weapon.is_none() {
            self.weapon = weapon;
        }
        // Le serveur n'a encore rien traité de nous : il nous place au point
        // d'apparition. On s'y met, sans rejouer.
        if acknowledged == 0 && self.history.is_empty() {
            self.predicted = *server;
            self.previous = *server;
            return false;
        }
        let predicted = self
            .history
            .iter()
            .find(|(command, ..)| command.sequence == acknowledged)
            .map(|(_, state, weapon)| (*state, *weapon));
        self.history
            .retain(|(command, ..)| command.sequence > acknowledged);
        // L'arme se corrige à part : elle ne déplace pas le joueur.
        if let (Some(server), Some((_, Some(predicted)))) = (weapon, predicted)
            && !predicted.agrees(&server)
        {
            let mut weapon = server;
            for (command, _, kept) in &mut self.history {
                weapon.advance(&TRAINING_RIFLE, command.buttons, dt);
                *kept = Some(weapon);
            }
            self.weapon = Some(weapon);
        }
        if predicted
            .is_some_and(|(p, _)| p.distance(server) <= TOLERANCE && p.grounded == server.grounded)
        {
            return false;
        }
        let before = Vec3::from(self.predicted.position);
        let mut state = *server;
        for (command, kept, _) in &mut self.history {
            state = step_in(&state, command, dt, self.world.as_deref());
            *kept = state;
        }
        let shift = before - Vec3::from(state.position);
        self.predicted = state;
        self.previous = state;
        // Grand écart (téléportation, réapparition) : on ne lisse pas.
        self.correction = if shift.length() < 2.0 {
            self.correction + shift
        } else {
            Vec3::ZERO
        };
        self.corrections += 1;
        true
    }
}

/// Position affichée du joueur local : entre les deux derniers pas, plus
/// l'écart de correction restant.
pub fn shown_position(player: &LocalPlayer, overstep: f32) -> Vec3 {
    Vec3::from(player.previous.position).lerp(
        Vec3::from(player.predicted.position),
        overstep.clamp(0.0, 1.0),
    ) + player.correction
}

#[cfg(test)]
mod tests {
    use super::*;
    use promethee_sim::{replay, step};

    const DT: f32 = 0.016;

    fn walking() -> PlayerInput {
        PlayerInput {
            forward: 127,
            ..PlayerInput::default()
        }
    }

    /// Sol plat de 40 × 40 m à y = 0.
    fn floor() -> std::sync::Arc<promethee_sim::collision::CollisionMesh> {
        std::sync::Arc::new(promethee_sim::collision::CollisionMesh::new(
            vec![
                [-20.0, 0.0, -20.0],
                [20.0, 0.0, -20.0],
                [20.0, 0.0, 20.0],
                [-20.0, 0.0, 20.0],
            ],
            vec![[0, 3, 2], [0, 2, 1]],
        ))
    }

    #[test]
    fn double_space_flies_offline_only() {
        let up = PlayerInput {
            jump: true,
            ..PlayerInput::default()
        };
        let toggle = PlayerInput {
            toggle_fly: true,
            ..up
        };
        // Hors ligne, dans une carte : le vol s'active et fait monter.
        let mut player = LocalPlayer {
            world: Some(floor()),
            ..LocalPlayer::default()
        };
        player.predict(&toggle, DT);
        assert!(player.flying);
        for _ in 0..120 {
            player.predict(&up, DT);
        }
        assert!(
            player.flying && player.predicted.position[1] > 10.0,
            "{:?}",
            player.predicted
        );
        // En ligne : jamais de vol (le serveur ne le connaît pas).
        let mut online = LocalPlayer {
            world: Some(floor()),
            online: true,
            ..LocalPlayer::default()
        };
        online.predict(&toggle, DT);
        assert!(!online.flying);
    }

    #[test]
    fn agreeing_server_needs_no_correction() {
        let mut player = LocalPlayer::default();
        let mut server = player.predicted;
        let input = walking();
        let commands: Vec<Command> = (0..10)
            .map(|_| player.predict(&input, DT).command)
            .collect();
        // Le serveur a traité les 6 premières, avec la même simulation.
        for command in &commands[..6] {
            server = step(&server, command, DT);
        }
        let before = player.predicted;
        assert!(!player.reconcile(commands[5].sequence, &server, None, DT));
        assert_eq!(player.predicted, before);
        assert_eq!(
            player.history.len(),
            4,
            "seules les commandes non acquittées restent"
        );
    }

    #[test]
    fn disagreement_rewinds_and_replays() {
        let mut player = LocalPlayer::default();
        let input = walking();
        let commands: Vec<Command> = (0..10)
            .map(|_| player.predict(&input, DT).command)
            .collect();
        // Le serveur nous a bloqués à 1 m (un mur, par exemple) après la 6e commande.
        let mut server = player.history[5].1;
        server.position[2] = 1.0;
        assert!(player.reconcile(commands[5].sequence, &server, None, DT));
        let expected = replay(&server, &commands[6..], DT);
        assert_eq!(player.predicted, expected);
        assert_eq!(player.corrections, 1);
        // L'affichage part de l'ancienne position et rejoint la nouvelle.
        assert!(player.correction.length() > 0.0);
        assert!((shown_position(&player, 1.0) - Vec3::from(expected.position)).length() > 0.0);
    }

    /// Le serveur a compté une balle de moins : le client reprend son compte
    /// et rejoue ce qui n'est pas acquitté, sans bouger.
    #[test]
    fn the_weapon_follows_the_server() {
        let mut player = LocalPlayer {
            weapon: Some(WeaponState::full(&TRAINING_RIFLE)),
            ..LocalPlayer::default()
        };
        let input = PlayerInput {
            fire: true,
            ..PlayerInput::default()
        };
        let steps: Vec<Prediction> = (0..20).map(|_| player.predict(&input, DT)).collect();
        let fired = steps.iter().filter(|p| p.fired).count();
        assert_eq!(fired, 3, "0, 0,12 et 0,24 s");
        let ammo = player.weapon.unwrap().ammo;
        assert_eq!(ammo, 27);
        let (command, state, weapon) = player.history[9];
        let agreed = weapon.unwrap();
        assert!(!player.reconcile(command.sequence, &state, Some(agreed), DT));
        assert_eq!(player.weapon.unwrap().ammo, ammo);
        let (command, state, weapon) = player.history[0];
        let server = WeaponState {
            ammo: weapon.unwrap().ammo - 1,
            ..weapon.unwrap()
        };
        assert!(!player.reconcile(command.sequence, &state, Some(server), DT));
        assert_eq!(player.weapon.unwrap().ammo, ammo - 1);
        assert_eq!(player.corrections, 0);
    }

    #[test]
    fn first_server_state_places_the_player() {
        let mut player = LocalPlayer::default();
        let spawn = PlayerState::at([2.0, 0.0, -5.0]);
        assert!(!player.reconcile(0, &spawn, None, DT));
        assert_eq!(player.predicted, spawn);
    }
}
