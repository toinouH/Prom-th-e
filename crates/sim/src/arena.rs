// SPDX-License-Identifier: MIT
//! Robots d'entraînement : des cibles avec des points de vie, qui tombent et
//! réapparaissent. Le serveur les fait vivre ; hors ligne, le client utilise
//! le même code chez lui.

use std::collections::VecDeque;

use crate::collision::{CollisionMesh, SPAWN_CLEARANCE, flags};
use crate::combat::{Hit, Shot, ShotKind, aim, body_distance, trace};
use crate::heroes::{Kit, Rockets};
use crate::mover::Mover;
use crate::{Command, PlayerState, step_in};

/// Hauteur d'où l'on doit voir un robot, et où l'on doit le voir.
const EYES: f32 = Mover::COMMON.eyes;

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

impl Bot {
    /// Retire des points de vie ; renvoie ceux perdus, et s'il tombe.
    fn hurt(&mut self, damage: u16) -> (u16, bool) {
        let damage = damage.min(self.health);
        self.health -= damage;
        if self.health == 0 {
            self.respawn = RESPAWN;
        }
        (damage, self.health == 0)
    }
}

/// Une roquette en vol.
#[derive(Clone, Debug)]
struct Rocket {
    shooter: u32,
    kind: Rockets,
    position: [f32; 3],
    direction: [f32; 3],
    /// Distance encore permise.
    left: f32,
}

/// Les robots, leurs tirs reçus et les roquettes en vol.
#[derive(Clone, Debug, Default)]
pub struct Arena {
    pub bots: Vec<Bot>,
    rockets: Vec<Rocket>,
    shots: u32,
}

impl Arena {
    /// Place au plus `count` robots autour de `spawn`, tournés vers lui, là
    /// où l'on tient debout et que l'on voit de `spawn`. Un sur deux fait
    /// une ronde de côté.
    pub fn new(count: usize, world: Option<&CollisionMesh>, spawn: [f32; 3]) -> Self {
        let mut arena = Self::default();
        let count = count.min(MAX_BOTS);
        let eyes = [spawn[0], spawn[1] + EYES, spawn[2]];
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
                let toward = [x - eyes[0], y + EYES - eyes[1], z - eyes[2]];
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

    /// Avance les robots et les roquettes d'un pas ; `tick` est celui des
    /// états annoncés. Renvoie les explosions.
    pub fn step(&mut self, tick: u32, dt: f32, world: Option<&CollisionMesh>) -> Vec<Shot> {
        self.step_bots(tick, dt, world);
        let mut shots = Vec::new();
        for mut rocket in std::mem::take(&mut self.rockets) {
            let length = (rocket.kind.speed * dt).min(rocket.left);
            let targets = self.bots.iter().filter(|bot| bot.alive());
            let targets = targets.map(|bot| (bot.id, bot.state.position));
            let impact = trace(rocket.position, rocket.direction, length, world, targets);
            rocket.left -= length;
            rocket.position = impact.point;
            if impact.target.is_some() || impact.normal != [0.0; 3] || rocket.left <= 0.0 {
                let struck = impact.target.map(|(id, _)| id);
                self.explode(&rocket, impact.normal, struck, world, &mut shots);
            } else {
                self.rockets.push(rocket);
            }
        }
        shots
    }

    /// Lance une roquette dans l'axe de la vue de `state`. Elle vole dans le
    /// présent du serveur : pas de retour en arrière comme pour une balle.
    pub fn launch(
        &mut self,
        shooter: u32,
        state: &PlayerState,
        kind: &Rockets,
        mover: &Mover,
        world: Option<&CollisionMesh>,
    ) -> Shot {
        let (origin, direction) = aim(state, mover);
        self.rockets.push(Rocket {
            shooter,
            kind: kind.clone(),
            position: origin,
            direction,
            left: kind.range,
        });
        let end = trace(origin, direction, kind.range, world, []);
        Shot {
            number: self.number(),
            kind: ShotKind::Launch,
            shooter,
            from: origin,
            to: end.point,
            normal: end.normal,
            hit: None,
        }
    }

    /// Dégâts d'une explosion : plein fouet pour `struck`, selon la distance
    /// pour ceux que rien n'abrite.
    fn explode(
        &mut self,
        rocket: &Rocket,
        normal: [f32; 3],
        struck: Option<u32>,
        world: Option<&CollisionMesh>,
        shots: &mut Vec<Shot>,
    ) {
        let point = rocket.position;
        // Un peu en avant de la surface, pour ne pas partir de dedans.
        let from = [0, 1, 2].map(|k| point[k] - rocket.direction[k] * 0.05 + normal[k] * 0.05);
        let mut hits = Vec::new();
        for bot in self.bots.iter_mut().filter(|bot| bot.alive()) {
            let damage = if struck == Some(bot.id) {
                rocket.kind.direct
            } else {
                let distance = body_distance(point, bot.state.position);
                if distance > rocket.kind.radius || sheltered(from, bot.state.position, world) {
                    continue;
                }
                let [center, edge] = rocket.kind.blast;
                center + (edge - center) * distance / rocket.kind.radius
            };
            let (damage, killed) = bot.hurt(damage.round() as u16);
            hits.push(Hit {
                target: bot.id,
                damage,
                head: false,
                killed,
            });
        }
        // Toujours une explosion, puis une annonce par cible de plus.
        for index in 0..hits.len().max(1) {
            shots.push(Shot {
                number: self.number(),
                kind: if index == 0 {
                    ShotKind::Blast
                } else {
                    ShotKind::Splash
                },
                shooter: rocket.shooter,
                from,
                to: point,
                // Une cible touchée n'est pas une surface à marquer.
                normal: if struck.is_some() { [0.0; 3] } else { normal },
                hit: hits.get(index).copied(),
            });
        }
    }

    fn number(&mut self) -> u32 {
        self.shots = self.shots.wrapping_add(1);
        self.shots
    }

    fn step_bots(&mut self, tick: u32, dt: f32, world: Option<&CollisionMesh>) {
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
        kit: &Kit,
        seen: u32,
        world: Option<&CollisionMesh>,
    ) -> Shot {
        let (origin, direction) = aim(state, &kit.mover);
        let weapon = &kit.weapon;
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
            let (damage, killed) = bot.hurt(weapon.damage_at(impact.distance, head));
            Some(Hit {
                target: id,
                damage,
                head,
                killed,
            })
        });
        Shot {
            number: self.number(),
            kind: ShotKind::Bullet,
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

/// Le décor protège-t-il de `from` une cible aux pieds en `feet` ? Les pieds,
/// le corps et la tête doivent tous être cachés.
fn sheltered(from: [f32; 3], feet: [f32; 3], world: Option<&CollisionMesh>) -> bool {
    world.is_some_and(|world| {
        [0.2, 0.9, 1.6].iter().all(|height| {
            let to = [
                feet[0] - from[0],
                feet[1] + height - from[1],
                feet[2] - from[2],
            ];
            let distance = (to[0] * to[0] + to[1] * to[1] + to[2] * to[2]).sqrt();
            world
                .raycast_past(from, to, distance, flags::PLAYER_ONLY)
                .is_some()
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heroes::{SOLDIER_76, TRAINING};

    const DT: f32 = 0.016;

    /// Tireur à l'origine, qui vise le corps d'un point.
    fn aiming_at(point: [f32; 3]) -> PlayerState {
        PlayerState {
            yaw: point[0].atan2(point[2]),
            pitch: ((point[1] + 0.8 - EYES) / point[0].hypot(point[2])).atan(),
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
            .map(|_| arena.fire(1000, &shooter, &TRAINING, 0, None))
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

    /// Lance une roquette et avance jusqu'à l'explosion.
    fn blast(arena: &mut Arena, shooter: &PlayerState, world: Option<&CollisionMesh>) -> Vec<Shot> {
        let rockets = SOLDIER_76.rockets.unwrap();
        let launch = arena.launch(1000, shooter, &rockets, &Mover::COMMON, world);
        assert_eq!((launch.kind, launch.hit), (ShotKind::Launch, None));
        for tick in 0..200 {
            let shots = arena.step(tick, DT, world);
            if !shots.is_empty() {
                assert!(arena.rockets.is_empty());
                return shots;
            }
        }
        panic!("pas d'explosion");
    }

    #[test]
    fn a_rocket_hurts_its_target_most_and_those_around() {
        let mut arena = Arena::new(3, None, [0.0; 3]);
        for (bot, x) in arena.bots.iter_mut().zip([0.0, 1.5, 6.0]) {
            bot.way = 0;
            bot.state.position = [x, 0.0, 10.0];
        }
        let shots = blast(&mut arena, &aiming_at([0.0, 0.0, 10.0]), None);
        let kinds: Vec<ShotKind> = shots.iter().map(|s| s.kind).collect();
        assert_eq!(kinds, [ShotKind::Blast, ShotKind::Splash]);
        let damage: Vec<u16> = shots.iter().map(|s| s.hit.unwrap().damage).collect();
        assert_eq!(damage[0], 110);
        assert!((40..75).contains(&damage[1]), "{damage:?}");
        assert_eq!(arena.bots[2].health, BOT_HEALTH, "trop loin");
    }

    #[test]
    fn a_wall_shelters_from_a_rocket() {
        let wall = CollisionMesh::new(
            vec![
                [-5.0, -1.0, 9.0],
                [5.0, -1.0, 9.0],
                [5.0, 5.0, 9.0],
                [-5.0, 5.0, 9.0],
            ],
            vec![[0, 1, 2], [0, 2, 3]],
        );
        let mut arena = Arena::new(1, None, [0.0; 3]);
        arena.bots[0].state.position = [0.0, 0.0, 10.0];
        let shots = blast(&mut arena, &aiming_at([0.0, 0.0, 10.0]), Some(&wall));
        assert_eq!((shots.len(), shots[0].hit), (1, None));
        assert!((shots[0].to[2] - 9.0).abs() < 1e-3 && shots[0].normal[2] < -0.9);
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
            arena.fire(1000, &shooter, &TRAINING, seen, None).hit
        };
        assert!(judge(0).is_some());
        assert!(judge(12).is_some(), "0,2 s de retard");
        assert!(judge(40).is_none(), "0,6 s : refusé");
        // Sans indication, l'instant présent : viser le passé rate.
        let shooter = aiming_at(places[59 - 25]);
        let mut now = arena.clone();
        assert_eq!(now.fire(1000, &shooter, &TRAINING, 0, None).hit, None);
    }
}
