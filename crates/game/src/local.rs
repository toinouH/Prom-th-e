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

use std::sync::Arc;

use client_net::game::{AbilityState, Command, EntityId, PlayerState};
use glam::Vec3;
use promethee_sim::abilities::{ABILITY_1, ABILITY_2, Abilities, ULTIMATE, step_hero};
use promethee_sim::combat::{FIRE, Fired, RELOAD, ROCKETS, WeaponState};
use promethee_sim::heroes::{Kit, TRAINING};
use promethee_sim::mover::Mover;
use promethee_sim::{CROUCH, DESCEND, JUMP, step_at};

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
    /// Première capacité (Maj) : course, bond…
    pub ability_1: bool,
    /// Seconde capacité (E).
    pub ability_2: bool,
    /// Capacité ultime (A).
    pub ultimate: bool,
    /// S'accroupir, tant que la touche est tenue.
    pub crouch: bool,
    pub rockets: bool,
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
    /// Ce qui est parti, depuis [`LocalPlayer::predicted`].
    pub fired: Fired,
}

/// Une commande envoyée, et ce que la prédiction en a fait.
#[derive(Debug, Clone, Copy)]
pub struct Step {
    pub command: Command,
    /// États juste après la commande.
    pub state: PlayerState,
    pub weapon: Option<WeaponState>,
    pub abilities: Abilities,
}

/// Joueur local et sa prédiction.
#[derive(Debug)]
pub struct LocalPlayer {
    /// Entité qui le représente sur le serveur, une fois connue.
    pub id: Option<EntityId>,
    /// État prédit au dernier pas, et celui d'avant (pour l'interpolation).
    pub predicted: PlayerState,
    pub previous: PlayerState,
    /// Commandes envoyées, pas encore acquittées.
    pub history: VecDeque<Step>,
    /// Arme prédite ; `None` : sans arme (serveur qui n'en gère pas).
    pub weapon: Option<WeaponState>,
    /// Charges et recharges de ses capacités.
    pub abilities: Abilities,
    /// Ce que sait faire le héros ; ne compte qu'avec une arme.
    pub kit: Arc<Kit>,
    /// Il court (dernier pas).
    pub sprinting: bool,
    pub next_sequence: u32,
    /// Écart d'affichage restant après une correction.
    pub correction: Vec3,
    /// Corrections faites (journal et tests).
    pub corrections: u32,
    /// Géométrie de collision, s'il y en a une.
    pub world: Option<Arc<promethee_sim::collision::CollisionMesh>>,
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
            abilities: Abilities::default(),
            kit: Arc::new(TRAINING),
            sprinting: false,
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
                (input.ability_1, ABILITY_1),
                (input.ability_2, ABILITY_2),
                (input.ultimate, ULTIMATE),
                (input.crouch, CROUCH),
                (input.rockets, ROCKETS),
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
        let mut fired = Fired::default();
        if let (Some(world), true) = (&self.world, self.flying) {
            let (next, landed) =
                promethee_sim::step_fly(&self.predicted, &command, dt, world, &self.kit.mover);
            self.predicted = next;
            if let Some(weapon) = &mut self.weapon {
                fired = weapon.step(&self.kit, command.buttons, dt, None);
            }
            if landed {
                self.flying = false;
                flight = Some(Flight::Landed);
            }
        } else {
            let mut step = Step {
                command,
                state: self.predicted,
                weapon: self.weapon,
                abilities: self.abilities,
            };
            fired = self.advance(&mut step, dt);
            self.predicted = step.state;
            self.weapon = step.weapon;
            self.abilities = step.abilities;
        }
        // Coincé sous un plafond bas, il reste accroupi et ne court pas.
        self.sprinting = self.weapon.is_some()
            && !self.flying
            && !self.abilities.rewinding()
            && self.predicted.crouch < 0.5
            && self.kit.sprinting(&command);
        self.history.push_back(Step {
            command,
            state: self.predicted,
            weapon: self.weapon,
            abilities: self.abilities,
        });
        while self.history.len() > MAX_REPLAY {
            self.history.pop_front();
        }
        Prediction {
            command,
            flight,
            fired,
        }
    }

    /// Le replace debout en `state`, comme à l'entrée : hors ligne, c'est nous
    /// qui jugeons.
    pub fn respawn(&mut self, state: PlayerState) {
        let charge = self.abilities.state.charge;
        self.predicted = state;
        self.previous = state;
        self.history.clear();
        self.weapon = self.weapon.map(|_| WeaponState::full(&self.kit.weapon));
        self.abilities = Abilities::full(&self.kit);
        self.abilities.state.charge = charge;
        self.flying = false;
    }

    /// Applique la commande de `step` à son état. Un serveur sans arme ne
    /// connaît pas non plus les capacités.
    fn advance(&self, step: &mut Step, dt: f32) -> Fired {
        let world = self.world.as_deref();
        let Some(weapon) = &mut step.weapon else {
            step.state = step_at(&step.state, &step.command, dt, world, &Mover::COMMON, 1.0);
            return Fired::default();
        };
        let gear = (weapon, &mut step.abilities);
        let (state, fired) = step_hero(&step.state, gear, &self.kit, &step.command, dt, world);
        step.state = state;
        fired
    }

    /// Le serveur a traité jusqu'à `acknowledged` et nous place en `server`,
    /// avec cette arme et ces capacités. Renvoie `true` s'il a fallu corriger
    /// la position.
    pub fn reconcile(
        &mut self,
        acknowledged: u32,
        server: &PlayerState,
        gear: Option<(WeaponState, AbilityState)>,
        dt: f32,
    ) -> bool {
        // Première arme annoncée, ou plus d'arme.
        if gear.is_none() || self.weapon.is_none() {
            self.weapon = gear.map(|(weapon, _)| weapon);
            self.abilities.state = gear.map(|(_, state)| state).unwrap_or_default();
        }
        // Lui seul compte les points de vie.
        if let Some((_, abilities)) = gear {
            self.abilities.state.hurt = abilities.hurt;
        }
        // Le serveur n'a encore rien traité de nous : il nous place au point
        // d'apparition. On s'y met, sans rejouer.
        if acknowledged == 0 && self.history.is_empty() {
            self.predicted = *server;
            self.previous = *server;
            return false;
        }
        let known = self
            .history
            .iter()
            .find(|step| step.command.sequence == acknowledged)
            .copied();
        self.history
            .retain(|step| step.command.sequence > acknowledged);
        let placed = known.is_some_and(|Step { state, .. }| {
            state.distance(server) <= TOLERANCE
                && state.grounded == server.grounded
                && (state.crouch - server.crouch).abs() < 0.02
        });
        let equipped = match (gear, known) {
            (Some((weapon, abilities)), Some(known)) => known
                .weapon
                .is_none_or(|w| w.agrees(&weapon) && known.abilities.state.agrees(&abilities)),
            _ => true,
        };
        if placed && equipped {
            return false;
        }
        // On repart de l'état du serveur et on rejoue la suite. Le chemin
        // parcouru, que le serveur n'envoie pas, reste le nôtre.
        let before = Vec3::from(self.predicted.position);
        let mut last = Step {
            command: Command::default(),
            state: match known {
                Some(known) if placed => known.state,
                _ => *server,
            },
            weapon: gear.map(|(weapon, _)| weapon),
            abilities: known.map_or(self.abilities, |known| known.abilities),
        };
        if let Some((_, state)) = gear {
            last.abilities.state = state;
        }
        let mut history = std::mem::take(&mut self.history);
        for step in &mut history {
            last.command = step.command;
            self.advance(&mut last, dt);
            *step = last;
        }
        self.history = history;
        self.weapon = last.weapon;
        self.abilities = last.abilities;
        let shift = before - Vec3::from(last.state.position);
        if placed && shift.length() <= TOLERANCE {
            // Seule l'arme différait : elle ne déplace pas le joueur.
            return false;
        }
        self.predicted = last.state;
        self.previous = last.state;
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

/// Accroupi (0 à 1), tel qu'affiché : entre les deux derniers pas.
pub fn shown_crouch(player: &LocalPlayer, overstep: f32) -> f32 {
    let (from, to) = (player.previous.crouch, player.predicted.crouch);
    from + (to - from) * overstep.clamp(0.0, 1.0)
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
    use promethee_sim::combat::TRAINING_RIFLE;
    use promethee_sim::heroes::{SOLDIER_76, TRACER};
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
        let mut server = player.history[5].state;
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
        let fired = steps.iter().filter(|p| p.fired.bullet).count();
        assert_eq!(fired, 3, "0, 0,12 et 0,24 s");
        let ammo = player.weapon.unwrap().ammo;
        assert_eq!(ammo, 27);
        let Step {
            command,
            state,
            weapon,
            abilities,
        } = player.history[9];
        let agreed = (weapon.unwrap(), abilities.state);
        assert!(!player.reconcile(command.sequence, &state, Some(agreed), DT));
        assert_eq!(player.weapon.unwrap().ammo, ammo);
        let Step {
            command,
            state,
            weapon,
            abilities,
        } = player.history[0];
        let server = WeaponState {
            ammo: weapon.unwrap().ammo - 1,
            ..weapon.unwrap()
        };
        let server = Some((server, abilities.state));
        assert!(!player.reconcile(command.sequence, &state, server, DT));
        assert_eq!(player.weapon.unwrap().ammo, ammo - 1);
        assert_eq!(player.corrections, 0);
    }

    /// La course n'existe qu'avec une arme, et se rejoue à la même vitesse.
    #[test]
    fn sprinting_is_replayed_at_the_same_speed() {
        let run = PlayerInput {
            ability_1: true,
            ..walking()
        };
        let mut player = LocalPlayer {
            kit: Arc::new(SOLDIER_76),
            ..LocalPlayer::default()
        };
        player.predict(&run, DT);
        let expected = step(&PlayerState::at([0.0; 3]), &player.history[0].command, DT);
        assert_eq!(player.predicted.position, expected.position);
        player.weapon = Some(WeaponState::full(&SOLDIER_76.weapon));
        for _ in 0..10 {
            player.predict(&run, DT);
        }
        assert!(player.sprinting);
        let Step {
            command,
            state: mut server,
            weapon,
            abilities,
        } = player.history[3];
        let gear = weapon.map(|weapon| (weapon, abilities.state));
        server.position[0] += 0.5;
        let expected = player.predicted.position[2];
        assert!(player.reconcile(command.sequence, &server, gear, DT));
        assert!((player.predicted.position[2] - expected).abs() < 1e-4);
        assert!((player.predicted.position[0] - 0.5).abs() < 1e-4);
    }

    fn tracer() -> LocalPlayer {
        LocalPlayer {
            weapon: Some(WeaponState::full(&TRACER.weapon)),
            abilities: Abilities::full(&TRACER),
            kit: Arc::new(TRACER),
            ..LocalPlayer::default()
        }
    }

    /// Le serveur refuse un bond (pas de charge pour lui) : le joueur revient,
    /// même si sa position d'avant était juste.
    #[test]
    fn a_dash_the_server_refuses_is_undone() {
        let mut player = tracer();
        player.predict(&walking(), DT);
        let dash = PlayerInput {
            ability_1: true,
            ..walking()
        };
        player.predict(&dash, DT);
        assert!(player.predicted.position[2] > 5.0);
        let first = player.history[0];
        let mut abilities = first.abilities.state;
        abilities.slots[0].charges = 0;
        abilities.slots[0].recharge = 2.0;
        let gear = Some((first.weapon.unwrap(), abilities));
        assert!(player.reconcile(first.command.sequence, &first.state, gear, DT));
        assert!(player.predicted.position[2] < 0.5);
        assert_eq!(player.abilities.state.slots[0].charges, 0);
    }

    /// Un retour en arrière prédit tombe juste après une correction : il se
    /// rejoue sur le chemin gardé.
    #[test]
    fn a_rewind_is_replayed_on_the_same_path() {
        let mut player = tracer();
        for _ in 0..100 {
            player.predict(&walking(), DT);
        }
        let back = PlayerInput {
            ability_2: true,
            ..PlayerInput::default()
        };
        for _ in 0..20 {
            player.predict(&back, DT);
        }
        assert!(player.abilities.rewinding());
        let expected = player.predicted;
        let at = player.history[player.history.len() - 10];
        let mut ammo = at.weapon.unwrap();
        ammo.ammo -= 2;
        let gear = Some((ammo, at.abilities.state));
        assert!(!player.reconcile(at.command.sequence, &at.state, gear, DT));
        assert_eq!(player.predicted, expected);
        assert!(player.abilities.rewinding());
    }

    #[test]
    fn first_server_state_places_the_player() {
        let mut player = LocalPlayer::default();
        let spawn = PlayerState::at([2.0, 0.0, -5.0]);
        assert!(!player.reconcile(0, &spawn, None, DT));
        assert_eq!(player.predicted, spawn);
    }
}
