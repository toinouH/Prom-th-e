// SPDX-License-Identifier: MIT
//! Monde du jeu côté client : ce que le serveur a dit, ce que le joueur
//! local prédit, et ce qu'il faut afficher à un instant donné.
//!
//! [`GameWorld::apply`] prend les événements neutres du réseau
//! ([`GameEvent`]) et renvoie les [`Change`] utiles à la coquille (pas de
//! simulation, journal, carte) ; [`GameWorld::remotes_at`] donne la position
//! affichée de chaque entité distante. Rien ici ne dépend d'une fenêtre ni
//! du rendu : tout se teste en mémoire.

use std::collections::BTreeMap;
use std::time::Duration;

use client_net::game::{Appearance, EntityId, EntityState, GameEvent, LEGACY_TICK, Shot};
use promethee_sim::arena::SEEN_UNIT;

use crate::clock::ServerClock;
use crate::local::LocalPlayer;
use crate::remote::{INTERPOLATION_DELAY, RemoteEntity, interpolate};

/// Ce qu'un événement a changé, pour la coquille (Bevy) et le journal.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// Nouveau pas de simulation annoncé par le serveur.
    Tick(Duration),
    /// Le serveur charge une map (GUID ORPHEUS).
    Map(u64),
    /// Empreinte de la géométrie que simule le serveur (0 : sol plat) ; la
    /// coquille décide si le joueur local s'y déplace.
    Geometry {
        collision: u64,
    },
    Spawned {
        id: EntityId,
        appearance: Appearance,
    },
    AppearanceChanged {
        id: EntityId,
        appearance: Appearance,
    },
    Despawned {
        id: EntityId,
    },
    /// Le serveur désigne l'entité du joueur local.
    LocalAssigned {
        id: EntityId,
    },
    /// Un tir jugé par le serveur.
    Shot(Shot),
    /// La prédiction a été corrigée par le serveur.
    Corrected {
        acknowledged: u32,
    },
}

/// État du jeu côté client.
#[derive(Debug)]
pub struct GameWorld {
    pub clock: ServerClock,
    /// Pas de simulation en cours.
    pub tick: Duration,
    pub remotes: BTreeMap<EntityId, RemoteEntity>,
    pub local: LocalPlayer,
}

impl Default for GameWorld {
    fn default() -> Self {
        Self {
            clock: ServerClock::default(),
            tick: LEGACY_TICK,
            remotes: BTreeMap::new(),
            local: LocalPlayer::default(),
        }
    }
}

impl GameWorld {
    /// Applique un événement reçu à l'instant local `now` (secondes).
    pub fn apply(&mut self, event: GameEvent, now: f64) -> Option<Change> {
        match event {
            GameEvent::SimulationRate { tick } => {
                self.clock.set_tick(tick);
                (self.tick != tick).then(|| {
                    self.tick = tick;
                    Change::Tick(tick)
                })
            }
            GameEvent::MapLoad { map } => Some(Change::Map(map)),
            GameEvent::WorldGeometry { collision } => Some(Change::Geometry { collision }),
            GameEvent::EntitySpawned { id, appearance } => match self.remotes.get_mut(&id) {
                Some(remote) if remote.appearance == appearance => None,
                Some(remote) => {
                    remote.appearance = appearance.clone();
                    Some(Change::AppearanceChanged { id, appearance })
                }
                None => {
                    self.remotes.insert(
                        id,
                        RemoteEntity {
                            id,
                            appearance: appearance.clone(),
                            history: Default::default(),
                            health: None,
                            fell: None,
                        },
                    );
                    Some(Change::Spawned { id, appearance })
                }
            },
            GameEvent::EntityMoved { id, tick, state } => {
                self.clock.observe(tick, now);
                if let Some(remote) = self.remotes.get_mut(&id) {
                    remote.record(tick, state);
                }
                None
            }
            GameEvent::LocalPlayer {
                id,
                acknowledged,
                state,
                weapon,
            } => {
                let assigned = self.local.id != Some(id);
                self.local.id = Some(id);
                let corrected =
                    self.local
                        .reconcile(acknowledged, &state, weapon, self.tick.as_secs_f32());
                if assigned {
                    Some(Change::LocalAssigned { id })
                } else {
                    corrected.then_some(Change::Corrected { acknowledged })
                }
            }
            GameEvent::EntityHealth { id, health, max } => {
                if let Some(remote) = self.remotes.get_mut(&id) {
                    remote.health = Some((health, max));
                    if health > 0 {
                        if remote.fell.take().is_some() {
                            // Réapparue ailleurs : pas de glissade jusque-là.
                            remote.history.clear();
                        }
                    } else if remote.fell.is_none() {
                        remote.fell = Some(now);
                    }
                }
                None
            }
            GameEvent::Shot(shot) => Some(Change::Shot(shot)),
            GameEvent::EntityDespawned { id } => {
                self.remotes.remove(&id).map(|_| Change::Despawned { id })
            }
        }
    }

    /// Instant du serveur affiché à l'instant local `now`, pour
    /// [`Command::seen`](client_net::game::Command::seen) ; 0 : inconnu.
    pub fn seen_at(&self, now: f64) -> u32 {
        self.clock.server_tick(now).map_or(0, |tick| {
            ((tick - INTERPOLATION_DELAY) * SEEN_UNIT).max(0.0) as u32
        })
    }

    /// Entités distantes (hors joueur local) et leur état affiché à
    /// l'instant local `now`, interpolé un peu dans le passé. Vide tant que
    /// l'horloge du serveur n'est pas connue.
    pub fn remotes_at(&self, now: f64) -> impl Iterator<Item = (&RemoteEntity, EntityState)> {
        let at = self
            .clock
            .server_tick(now)
            .map(|tick| tick - INTERPOLATION_DELAY);
        let local = self.local.id;
        self.remotes.values().filter_map(move |remote| {
            if Some(remote.id) == local {
                return None; // affiché depuis sa prédiction
            }
            Some((remote, interpolate(&remote.history, at?)?))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use client_net::game::PlayerState;

    fn at(x: f32) -> EntityState {
        EntityState {
            position: [x, 0.0, 0.0],
            yaw: 0.0,
            crouch: 0.0,
        }
    }

    fn hero(name: &str) -> Appearance {
        Appearance {
            hero: name.into(),
            skin: None,
        }
    }

    #[test]
    fn events_become_remote_entities_shown_in_the_past() {
        let mut world = GameWorld::default();
        let tick = Duration::from_millis(10);
        assert_eq!(
            world.apply(GameEvent::SimulationRate { tick }, 0.0),
            Some(Change::Tick(tick))
        );
        assert_eq!(world.apply(GameEvent::SimulationRate { tick }, 0.0), None);
        assert_eq!(
            world.apply(
                GameEvent::EntitySpawned {
                    id: 7,
                    appearance: hero("mannequin")
                },
                0.0
            ),
            Some(Change::Spawned {
                id: 7,
                appearance: hero("mannequin")
            })
        );
        // Tick n reçu à n × 10 ms : à 100 ms, on affiche le tick 8.
        for n in 0..=10 {
            world.apply(
                GameEvent::EntityMoved {
                    id: 7,
                    tick: n,
                    state: at(n as f32),
                },
                f64::from(n) * 0.010,
            );
        }
        let shown: Vec<_> = world.remotes_at(0.100).collect();
        assert_eq!(shown.len(), 1);
        assert!(
            (shown[0].1.position[0] - 8.0).abs() < 0.01,
            "{:?}",
            shown[0].1
        );
        // Même apparence : rien ; autre héros : changement.
        assert_eq!(
            world.apply(
                GameEvent::EntitySpawned {
                    id: 7,
                    appearance: hero("mannequin")
                },
                0.1
            ),
            None
        );
        assert!(matches!(
            world.apply(
                GameEvent::EntitySpawned {
                    id: 7,
                    appearance: hero("soldier-76")
                },
                0.1
            ),
            Some(Change::AppearanceChanged { id: 7, .. })
        ));
        assert_eq!(
            world.apply(GameEvent::EntityDespawned { id: 7 }, 0.2),
            Some(Change::Despawned { id: 7 })
        );
        assert_eq!(world.remotes_at(0.2).count(), 0);
    }

    #[test]
    fn local_player_is_assigned_and_not_shown_as_remote() {
        let mut world = GameWorld::default();
        world.apply(
            GameEvent::EntitySpawned {
                id: 3,
                appearance: hero("soldier-76"),
            },
            0.0,
        );
        world.apply(
            GameEvent::EntityMoved {
                id: 3,
                tick: 1,
                state: at(0.0),
            },
            0.0,
        );
        let spawn = PlayerState::at([2.0, 0.0, -5.0]);
        assert_eq!(
            world.apply(
                GameEvent::LocalPlayer {
                    id: 3,
                    acknowledged: 0,
                    state: spawn,
                    weapon: None,
                },
                0.0
            ),
            Some(Change::LocalAssigned { id: 3 })
        );
        assert_eq!(world.local.predicted, spawn);
        assert_eq!(world.remotes_at(1.0).count(), 0);
    }
}
