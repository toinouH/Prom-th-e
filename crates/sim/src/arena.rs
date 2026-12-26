// SPDX-License-Identifier: MIT
//! Robots d'entraînement : des cibles avec des points de vie, qui tombent et
//! réapparaissent. Le serveur les fait vivre ; hors ligne, le client utilise
//! le même code chez lui.

use std::collections::VecDeque;

use crate::collision::{CollisionMesh, SPAWN_CLEARANCE};
use crate::combat::{EYE_HEIGHT, Hit, Shot, Weapon, aim, trace};
use crate::{Command, PlayerState, step_in};

/// Points de vie d'un robot.
pub const BOT_HEALTH: u16 = 200;
/// Secondes avant qu'un robot abattu réapparaisse.
pub const RESPAWN: f32 = 3.0;
/// Nom du héros dont les robots prennent le modèle.
pub const BOT_HERO: &str = "mannequin";
/// Premier identifiant d'entité des robots.
pub const FIRST_BOT: u32 = 1;
/// Robots au plus (leurs identifiants restent sous ceux des joueurs).
pub const MAX_BOTS: usize = 64;

/// Positions gardées par robot, une par tick : de quoi juger un tir selon ce
/// que voyait le tireur, pas plus (un quart de seconde).
const HISTORY: usize = 16;
/// Demi-longueur de la ronde d'un robot mobile, en mètres.
const PATROL: f32 = 2.0;
/// Écart minimal entre deux robots, en mètres.
const SPACING: f32 = 4.0;

/// Position d'affichage d'une entité, en ticks du serveur × 256.
pub const SEEN_UNIT: f64 = 256.0;

#[derive(Clone, Debug)]
pub struct Bot {
    pub id: u32,
    pub state: PlayerState,
    pub health: u16,
    home: [f32; 3],
    /// Sens de la ronde (-1 ou 1) ; 0 : immobile.
    way: i8,
    respawn: f32,
    history: VecDeque<(u32, [f32; 3])>,
}

impl Bot {
    pub fn alive(&self) -> bool {
        self.health > 0
    }

    /// Position au tick `at` (fractionnaire), dans l'historique gardé.
    fn position_at(&self, at: f64) -> [f32; 3] {
        let after = self.history.partition_point(|(t, _)| f64::from(*t) <= at);
        let (Some(from), Some(to)) = (
            self.history.get(after.saturating_sub(1)),
            self.history.get(after).or(self.history.back()),
        ) else {
            return self.state.position;
        };
        let span = f64::from(to.0) - f64::from(from.0);
        let part = if span > 0.0 {
            ((at - f64::from(from.0)) / span).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        [0, 1, 2].map(|k| from.1[k] + (to.1[k] - from.1[k]) * part)
    }
}

/// Les robots et leurs tirs reçus.
#[derive(Clone, Debug, Default)]
pub struct Arena {
    pub bots: Vec<Bot>,
    shots: u32,
}

impl Arena {
    /// Place au plus `count` robots autour de `spawn`, tournés vers lui, là
    /// où l'on tient debout et que l'on voit de `spawn`. Un sur deux fait
    /// une ronde de côté.
    pub fn new(count: usize, world: Option<&CollisionMesh>, spawn: [f32; 3]) -> Self {
        let mut arena = Self::default();
        let count = count.min(MAX_BOTS);
        let eyes = [spawn[0], spawn[1] + EYE_HEIGHT, spawn[2]];
        // Des cercles de plus en plus larges, en partant de devant.
        'rings: for ring in 0..8 {
            let radius = 7.0 + 4.0 * ring as f32;
            for step in 0..24 {
                if arena.bots.len() >= count {
                    break 'rings;
                }
                let turn = (step + 1) / 2 * if step % 2 == 0 { 1 } else { -1 };
                let angle = turn as f32 * std::f32::consts::TAU / 24.0;
                let (sin, cos) = angle.sin_cos();
                let (x, z) = (spawn[0] + sin * radius, spawn[2] + cos * radius);
                let place = match world {
                    None => Some(spawn[1]),
                    Some(world) => world.spawn_floor(x, z, SPAWN_CLEARANCE),
                };
                let Some(y) = place.filter(|y| (y - spawn[1]).abs() < 3.0) else {
                    continue;
                };
                let apart = arena.bots.iter().all(|bot| {
                    let (dx, dz) = (bot.home[0] - x, bot.home[2] - z);
                    dx * dx + dz * dz >= SPACING * SPACING
                });
                let toward = [x - eyes[0], y + EYE_HEIGHT - eyes[1], z - eyes[2]];
                let distance =
                    (toward[0] * toward[0] + toward[1] * toward[1] + toward[2] * toward[2]).sqrt();
                let hidden = world.is_some_and(|w| w.blocked(eyes, toward, distance));
                if !apart || hidden {
                    continue;
                }
                let index = arena.bots.len() as u32;
                let home = [x, y, z];
                arena.bots.push(Bot {
                    id: FIRST_BOT + index,
                    state: PlayerState {
                        yaw: (-sin).atan2(-cos),
                        grounded: true,
                        ..PlayerState::at(home)
                    },
                    health: BOT_HEALTH,
                    home,
                    way: i8::from(index % 2 == 1),
                    respawn: 0.0,
                    history: VecDeque::new(),
                });
            }
        }
        arena
    }

    /// Avance les robots d'un pas ; `tick` est celui des états annoncés.
    pub fn step(&mut self, tick: u32, dt: f32, world: Option<&CollisionMesh>) {
        for bot in &mut self.bots {
            if !bot.alive() {
                bot.respawn -= dt;
                if bot.respawn > 0.0 {
                    continue;
                }
                bot.health = BOT_HEALTH;
                bot.history.clear();
                bot.state.position = bot.home;
                bot.state.velocity = [0.0; 3];
                bot.state.grounded = true;
            }
            if bot.way != 0 {
                let command = Command {
                    right: bot.way * 50,
                    yaw: bot.state.yaw,
                    ..Command::default()
                };
                let next = step_in(&bot.state, &command, dt, world);
                let (dx, dz) = (
                    next.position[0] - bot.home[0],
                    next.position[2] - bot.home[2],
                );
                let moved = next.distance(&bot.state);
                // Demi-tour au bout de la ronde, contre un mur ou au bord
                // d'un vide (le pas n'est alors pas fait).
                if dx * dx + dz * dz > PATROL * PATROL || !next.grounded || moved < 0.01 {
                    bot.way = -bot.way;
                } else {
                    bot.state = next;
                }
            }
            bot.history.push_back((tick, bot.state.position));
            while bot.history.len() > HISTORY {
                bot.history.pop_front();
            }
        }
    }

    /// Juge un tir : `state` est le tireur au moment du tir, `seen` l'instant
    /// du serveur qu'il voyait ([`SEEN_UNIT`]) ; 0 : l'instant présent.
    pub fn fire(
        &mut self,
        shooter: u32,
        state: &PlayerState,
        weapon: &Weapon,
        seen: u32,
        world: Option<&CollisionMesh>,
    ) -> Shot {
        let (origin, direction) = aim(state);
        let at = match seen {
            0 => f64::INFINITY,
            seen => f64::from(seen) / SEEN_UNIT,
        };
        let targets: Vec<(u32, [f32; 3])> = self
            .bots
            .iter()
            .filter(|bot| bot.alive())
            .map(|bot| (bot.id, bot.position_at(at)))
            .collect();
        let impact = trace(origin, direction, weapon.range, world, targets);
        let hit = impact.target.and_then(|(id, head)| {
            let bot = self.bots.iter_mut().find(|bot| bot.id == id)?;
            let damage = weapon.damage_at(impact.distance, head).min(bot.health);
            bot.health -= damage;
            if bot.health == 0 {
                bot.respawn = RESPAWN;
            }
            Some(Hit {
                target: id,
                damage,
                head,
                killed: bot.health == 0,
            })
        });
        self.shots = self.shots.wrapping_add(1);
        Shot {
            number: self.shots,
            shooter,
            from: origin,
            to: impact.point,
            normal: if hit.is_some() {
                [0.0; 3]
            } else {
                impact.normal
            },
            hit,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::TRAINING_RIFLE;

    const DT: f32 = 0.016;

    /// Tireur à l'origine, qui vise le corps d'un point.
    fn aiming_at(point: [f32; 3]) -> PlayerState {
        PlayerState {
            yaw: point[0].atan2(point[2]),
            pitch: ((point[1] + 0.8 - EYE_HEIGHT) / point[0].hypot(point[2])).atan(),
            ..PlayerState::at([0.0; 3])
        }
    }

    #[test]
    fn bots_stand_apart_and_in_sight() {
        let arena = Arena::new(6, None, [0.0; 3]);
        assert_eq!(arena.bots.len(), 6);
        for (i, a) in arena.bots.iter().enumerate() {
            for b in &arena.bots[i + 1..] {
                assert!(a.state.distance(&b.state) >= SPACING);
            }
        }
        // Le premier est droit devant, tourné vers le joueur.
        let first = &arena.bots[0].state;
        assert!(first.position[0].abs() < 1e-3 && first.position[2] > 5.0);
        assert!((first.yaw.abs() - std::f32::consts::PI).abs() < 1e-3);
    }

    #[test]
    fn a_bot_falls_then_comes_back() {
        let mut arena = Arena::new(1, None, [0.0; 3]);
        let shooter = aiming_at(arena.bots[0].state.position);
        let shots: Vec<Shot> = (0..11)
            .map(|_| arena.fire(1000, &shooter, &TRAINING_RIFLE, 0, None))
            .collect();
        let damage: u16 = shots.iter().filter_map(|s| s.hit).map(|h| h.damage).sum();
        assert_eq!(damage, BOT_HEALTH);
        assert!(shots[9].hit.unwrap().killed && shots[8].hit.is_some_and(|h| !h.killed));
        assert_eq!(shots[10].hit, None, "à terre, on ne le touche plus");
        assert!(shots.windows(2).all(|w| w[1].number == w[0].number + 1));
        let steps = (0..1000)
            .take_while(|tick| {
                arena.step(*tick, DT, None);
                !arena.bots[0].alive()
            })
            .count();
        assert!((steps as f32 * DT - RESPAWN).abs() < 0.05, "{steps}");
        assert_eq!(arena.bots[0].health, BOT_HEALTH);
    }

    #[test]
    fn patrols_stay_near_home() {
        let mut arena = Arena::new(2, None, [0.0; 3]);
        let start = arena.bots[1].state;
        let mut farthest = 0.0f32;
        for tick in 0..2000 {
            arena.step(tick, DT, None);
            farthest = farthest.max(arena.bots[1].state.distance(&start));
        }
        assert!((1.5..=PATROL).contains(&farthest), "{farthest}");
    }

    /// Un tir est jugé selon ce que voyait le tireur, mais pas au delà de
    /// l'historique gardé.
    #[test]
    fn a_shot_hits_where_the_target_was_seen() {
        let mut arena = Arena::new(2, None, [0.0; 3]);
        arena.bots.remove(0);
        let mut places = Vec::new();
        for tick in 1..=60 {
            arena.step(tick, DT, None);
            places.push(arena.bots[0].state.position);
        }
        let judge = |back: usize| {
            let mut arena = arena.clone();
            let shooter = aiming_at(places[59 - back]);
            let seen = ((60 - back) as f64 * SEEN_UNIT) as u32;
            arena.fire(1000, &shooter, &TRAINING_RIFLE, seen, None).hit
        };
        assert!(judge(0).is_some());
        assert!(judge(12).is_some(), "0,2 s de retard");
        assert!(judge(40).is_none(), "0,6 s : refusé");
        // Sans indication, l'instant présent : viser le passé rate.
        let shooter = aiming_at(places[59 - 25]);
        let mut now = arena.clone();
        assert_eq!(now.fire(1000, &shooter, &TRAINING_RIFLE, 0, None).hit, None);
    }
}
