// SPDX-License-Identifier: MIT
//! Robots d'entraînement : des cibles avec des points de vie, qui tombent et
//! réapparaissent. Le serveur les fait vivre ; hors ligne, le client utilise
//! le même code chez lui.

use std::collections::VecDeque;

use crate::abilities::{Abilities, Field};
use crate::bomb::{Bomb, Flight};
use crate::collision::{CollisionMesh, SPAWN_CLEARANCE, flags};
use crate::combat::{Hit, Shot, ShotKind, aim, body_distance, faded, guided, trace};
use crate::heroes::{Kit, Rockets};
use crate::mover::Mover;
use crate::{Command, PlayerState, step_in};

/// Hauteur d'où l'on doit voir un robot, et où l'on doit le voir.
const EYES: f32 = Mover::COMMON.eyes;

/// Points de vie d'un robot.
pub const BOT_HEALTH: u16 = 200;
/// Secondes avant qu'un robot abattu réapparaisse.
pub const RESPAWN: f32 = 3.0;
/// Paquet dont les robots prennent le modèle : celui du robot d'entraînement du
/// jeu. Un client qui ne l'a pas montre le mannequin.
pub const BOT_HERO: &str = "training-bot";
/// Premier identifiant d'entité des robots.
pub const FIRST_BOT: u32 = 1;
/// Robots au plus (leurs identifiants restent sous ceux des joueurs).
pub const MAX_BOTS: usize = 64;

/// Place d'un robot : ses pieds, et où il regarde.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub position: [f32; 3],
    pub yaw: f32,
    /// Il tire, toujours droit devant lui.
    pub fires: bool,
    /// Il reste sur place.
    pub still: bool,
}

/// Arme d'un robot : des balles qu'on voit venir.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bolts {
    pub damage: f32,
    /// En m/s.
    pub speed: f32,
    /// Secondes entre deux balles.
    pub interval: f32,
    /// En mètres.
    pub range: f32,
    pub falloff: [f32; 2],
    pub far: f32,
}

/// Un robot armé tire des salves de ce nombre de balles, avec cette pause, tant
/// qu'un joueur est assez près pour le voir. Choix de Prométhée.
const SALVO: u32 = 8;
const PAUSE: f32 = 2.5;
const SIGHT: f32 = 80.0;

/// Un joueur, pour ce que le reste du monde lui fait. Ses points de vie sont
/// ceux de [`crate::abilities::AbilityState::hurt`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fighter {
    pub id: u32,
    pub feet: [f32; 3],
    pub health: f32,
    pub hurt: f32,
    /// Secondes avant de se relever ; 0 : debout.
    pub down: f32,
    /// Il se relève à ce pas : à replacer.
    pub back: bool,
}

impl Fighter {
    fn alive(&self) -> bool {
        self.hurt < self.health
    }

    /// Avance l'attente d'un joueur à terre.
    fn rest(&mut self, dt: f32) {
        self.back = false;
        if self.alive() {
            self.down = 0.0;
        } else if self.down <= 0.0 {
            self.down = RESPAWN;
        } else {
            self.down -= dt;
            if self.down <= 0.0 {
                (self.down, self.hurt, self.back) = (0.0, 0.0, true);
            }
        }
    }
}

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
    armed: bool,
    /// Balles tirées de la salve, et secondes avant la suivante.
    salvo: u32,
    wait: f32,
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

/// Une bombe lancée, en l'air ou collée.
#[derive(Clone, Copy, Debug)]
struct Thrown {
    shooter: u32,
    kind: Bomb,
    flight: Flight,
    /// Collée : à quelle surface, ou à quelle cible et à quelle place sur elle.
    stuck: Option<Hold>,
    /// Secondes avant l'explosion, une fois collée ; en l'air, avant l'oubli.
    left: f32,
}

#[derive(Clone, Copy, Debug)]
enum Hold {
    Surface([f32; 3]),
    Target(u32, [f32; 3]),
}

/// Vol le plus long d'une bombe, en secondes : au-delà, elle est tombée dans le
/// vide.
const LOST: f32 = 10.0;

/// Une explosion à juger.
struct Blast {
    shooter: u32,
    kind: ShotKind,
    point: [f32; 3],
    /// D'où partent les dégâts, un peu en avant de la surface.
    from: [f32; 3],
    normal: [f32; 3],
    /// Cible touchée de plein fouet, et ses dégâts.
    struck: Option<(u32, f32)>,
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

/// Une balle de robot en vol.
#[derive(Clone, Copy, Debug)]
struct Bolt {
    shooter: u32,
    kind: Bolts,
    position: [f32; 3],
    direction: [f32; 3],
    done: f32,
}

/// Un champ de soins posé.
#[derive(Clone, Copy, Debug)]
struct Laid {
    kind: Field,
    center: [f32; 3],
    left: f32,
}

/// Les robots, leurs tirs reçus et les roquettes en vol.
#[derive(Clone, Debug, Default)]
pub struct Arena {
    pub bots: Vec<Bot>,
    rockets: Vec<Rocket>,
    bombs: Vec<Thrown>,
    fields: Vec<Laid>,
    /// Arme des robots armés.
    arms: Option<Bolts>,
    bolts: Vec<Bolt>,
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
                    armed: false,
                    salvo: 0,
                    wait: 0.0,
                    history: VecDeque::new(),
                });
            }
        }
        arena
    }

    /// Les robots d'une carte, à leur place.
    pub fn placed(places: &[Place], arms: Option<Bolts>, world: Option<&CollisionMesh>) -> Self {
        let bots = places
            .iter()
            .take(MAX_BOTS)
            .enumerate()
            .map(|(index, place)| {
                let [x, y, z] = place.position;
                // Posé sur le sol de la carte, s'il y en a un juste dessous.
                let floor = world.and_then(|world| {
                    let ray = world.raycast([x, y + 1.0, z], [0.0, -1.0, 0.0], 3.0)?;
                    Some(y + 1.0 - ray.distance)
                });
                let home = [x, floor.unwrap_or(y), z];
                Bot {
                    id: FIRST_BOT + index as u32,
                    state: PlayerState {
                        yaw: place.yaw,
                        grounded: true,
                        ..PlayerState::at(home)
                    },
                    health: BOT_HEALTH,
                    home,
                    way: i8::from(index % 2 == 1 && !place.still),
                    respawn: 0.0,
                    armed: place.fires,
                    salvo: 0,
                    wait: PAUSE,
                    history: VecDeque::new(),
                }
            });
        Self {
            bots: bots.collect(),
            arms,
            ..Self::default()
        }
    }

    /// Avance les robots, les projectiles et les champs d'un pas ; `tick` est
    /// celui des états annoncés. Renvoie les explosions et les tirs des robots.
    /// Ce qui arrive aux joueurs est écrit dans `fighters`.
    pub fn step(
        &mut self,
        tick: u32,
        dt: f32,
        world: Option<&CollisionMesh>,
        fighters: &mut [Fighter],
    ) -> Vec<Shot> {
        self.step_bots(tick, dt, world);
        let mut shots = Vec::new();
        for fighter in fighters.iter_mut() {
            fighter.rest(dt);
        }
        self.step_fields(dt, fighters);
        self.step_bolts(dt, world, fighters, &mut shots);
        self.shoot(dt, world, fighters, &mut shots);
        for mut rocket in std::mem::take(&mut self.rockets) {
            let length = (rocket.kind.speed * dt).min(rocket.left);
            let targets = self.bots.iter().filter(|bot| bot.alive());
            let targets = targets.map(|bot| (bot.id, bot.state.position));
            let impact = trace(rocket.position, rocket.direction, length, world, targets);
            rocket.left -= length;
            rocket.position = impact.point;
            if impact.target.is_some() || impact.normal != [0.0; 3] || rocket.left <= 0.0 {
                let struck = impact.target.map(|(id, _)| id);
                let (point, normal) = (rocket.position, impact.normal);
                let kind = rocket.kind;
                let blast = Blast {
                    shooter: rocket.shooter,
                    kind: ShotKind::Blast,
                    point,
                    from: [0, 1, 2]
                        .map(|k| point[k] - rocket.direction[k] * 0.05 + normal[k] * 0.05),
                    normal,
                    struck: struck.map(|id| (id, kind.direct)),
                };
                let [center, edge] = kind.blast;
                let damage = |distance: f32| {
                    let part = distance / kind.radius;
                    (part <= 1.0).then_some(center + (edge - center) * part)
                };
                self.explode(blast, damage, world, &mut shots);
            } else {
                self.rockets.push(rocket);
            }
        }
        for bomb in std::mem::take(&mut self.bombs) {
            self.step_bomb(bomb, dt, world, &mut shots);
        }
        shots
    }

    /// Pose un champ de soins aux pieds de `state`, sur le sol.
    pub fn lay(
        &mut self,
        shooter: u32,
        state: &PlayerState,
        kind: &Field,
        world: Option<&CollisionMesh>,
    ) -> Shot {
        let [x, y, z] = state.position;
        let from = [x, y + 0.5, z];
        let floor = match world {
            Some(world) => world.raycast(from, [0.0, -1.0, 0.0], 50.0),
            None => None,
        };
        let low = floor.map_or(if world.is_some() { y } else { 0.0 }, |hit| {
            from[1] - hit.distance
        });
        let center = [x, low, z];
        self.fields.push(Laid {
            kind: *kind,
            center,
            left: kind.duration,
        });
        Shot {
            number: self.number(),
            kind: ShotKind::Field,
            shooter,
            from,
            to: center,
            normal: [kind.radius, kind.duration, 0.0],
            hit: None,
        }
    }

    fn step_fields(&mut self, dt: f32, fighters: &mut [Fighter]) {
        self.fields.retain_mut(|field| {
            let time = field.left.min(dt);
            field.left -= dt;
            for fighter in fighters.iter_mut().filter(|fighter| fighter.alive()) {
                if body_distance(field.center, fighter.feet) <= field.kind.radius {
                    fighter.hurt = (fighter.hurt - field.kind.heal * time).max(0.0);
                }
            }
            field.left > 0.0
        });
    }

    fn step_bolts(
        &mut self,
        dt: f32,
        world: Option<&CollisionMesh>,
        fighters: &mut [Fighter],
        shots: &mut Vec<Shot>,
    ) {
        for mut bolt in std::mem::take(&mut self.bolts) {
            let from = bolt.position;
            let length = (bolt.kind.speed * dt).min(bolt.kind.range - bolt.done);
            let targets = fighters.iter().filter(|fighter| fighter.alive());
            let targets = targets.map(|fighter| (fighter.id, fighter.feet));
            let impact = trace(from, bolt.direction, length, world, targets);
            bolt.done += impact.distance;
            bolt.position = impact.point;
            let hit = impact.target.and_then(|(id, _)| {
                let fighter = fighters.iter_mut().find(|fighter| fighter.id == id)?;
                let part = faded(bolt.done, bolt.kind.falloff, bolt.kind.far);
                let left = fighter.health - fighter.hurt;
                let damage = (bolt.kind.damage * part).min(left);
                fighter.hurt += damage;
                Some(Hit {
                    target: id,
                    damage: damage.round() as u16,
                    head: false,
                    killed: !fighter.alive(),
                })
            });
            if hit.is_some() || impact.normal != [0.0; 3] {
                shots.push(Shot {
                    number: self.number(),
                    kind: ShotKind::Strike,
                    shooter: bolt.shooter,
                    from,
                    to: impact.point,
                    normal: if hit.is_some() {
                        [0.0; 3]
                    } else {
                        impact.normal
                    },
                    hit,
                });
            } else if bolt.done < bolt.kind.range {
                self.bolts.push(bolt);
            }
        }
    }

    /// Les robots armés tirent droit devant eux, qu'on y soit ou non.
    fn shoot(
        &mut self,
        dt: f32,
        world: Option<&CollisionMesh>,
        fighters: &[Fighter],
        shots: &mut Vec<Shot>,
    ) {
        let Some(arms) = self.arms else { return };
        let mut fired = Vec::new();
        for bot in self.bots.iter_mut().filter(|bot| bot.armed && bot.alive()) {
            bot.wait -= dt;
            if bot.wait > 0.0 {
                continue;
            }
            let [x, y, z] = bot.state.position;
            let from = [x, y + EYES * 0.75, z];
            let near = |fighter: &Fighter| {
                let path = [0, 1, 2].map(|k| fighter.feet[k] - from[k]);
                path.iter().map(|k| k * k).sum::<f32>() <= SIGHT * SIGHT
            };
            if !fighters.iter().any(near) {
                (bot.salvo, bot.wait) = (0, 0.25);
                continue;
            }
            let direction = [bot.state.yaw.sin(), 0.0, bot.state.yaw.cos()];
            bot.salvo += 1;
            bot.wait += arms.interval;
            if bot.salvo >= SALVO {
                (bot.salvo, bot.wait) = (0, PAUSE);
            }
            fired.push(Bolt {
                shooter: bot.id,
                kind: arms,
                position: from,
                direction,
                done: 0.0,
            });
        }
        for bolt in fired {
            let end = trace(bolt.position, bolt.direction, arms.range, world, []);
            shots.push(Shot {
                number: self.number(),
                kind: ShotKind::Bolt,
                shooter: bolt.shooter,
                from: bolt.position,
                to: end.point,
                normal: end.normal,
                hit: None,
            });
            self.bolts.push(bolt);
        }
    }

    /// Lance une bombe dans l'axe de la vue de `state`.
    pub fn throw(&mut self, shooter: u32, state: &PlayerState, kind: &Bomb, mover: &Mover) -> Shot {
        let (origin, direction) = aim(state, mover);
        let flight = kind.thrown(origin, direction);
        self.bombs.push(Thrown {
            shooter,
            kind: *kind,
            flight,
            stuck: None,
            left: LOST,
        });
        Shot {
            number: self.number(),
            kind: ShotKind::Throw,
            shooter,
            from: origin,
            to: [0, 1, 2].map(|k| origin[k] + flight.velocity[k]),
            normal: [0.0; 3],
            hit: None,
        }
    }

    fn step_bomb(
        &mut self,
        mut bomb: Thrown,
        dt: f32,
        world: Option<&CollisionMesh>,
        shots: &mut Vec<Shot>,
    ) {
        bomb.left -= dt;
        let Some(hold) = bomb.stuck else {
            let from = bomb.flight.position;
            let wall = bomb.kind.fly(&mut bomb.flight, dt, world);
            let point = bomb.flight.position;
            let near = |bot: &&mut Bot| {
                bot.alive() && body_distance(point, bot.state.position) <= bomb.kind.size
            };
            let mut hit = None;
            if let Some(bot) = self.bots.iter_mut().find(near) {
                let feet = bot.state.position;
                let place = [0, 1, 2].map(|k| point[k] - feet[k]);
                bomb.stuck = Some(Hold::Target(bot.id, place));
                let (damage, killed) = bot.hurt(bomb.kind.stick.round() as u16);
                hit = Some(Hit {
                    target: bot.id,
                    damage,
                    head: false,
                    killed,
                });
            } else if let Some(normal) = wall {
                bomb.stuck = Some(Hold::Surface(normal));
            }
            if bomb.stuck.is_some() {
                bomb.left = bomb.kind.fuse;
                shots.push(Shot {
                    number: self.number(),
                    kind: ShotKind::Stick,
                    shooter: bomb.shooter,
                    from,
                    to: point,
                    normal: wall.filter(|_| hit.is_none()).unwrap_or_default(),
                    hit,
                });
            }
            // Partie dans le vide : oubliée.
            if bomb.left > 0.0 {
                self.bombs.push(bomb);
            }
            return;
        };
        let (mut normal, mut struck) = ([0.0; 3], None);
        match hold {
            Hold::Surface(surface) => normal = surface,
            // Une cible à terre laisse la bombe où elle est.
            Hold::Target(id, place) => {
                let mut bots = self.bots.iter();
                if let Some(bot) = bots.find(|bot| bot.id == id && bot.alive()) {
                    let feet = bot.state.position;
                    bomb.flight.position = [0, 1, 2].map(|k| feet[k] + place[k]);
                    struck = Some(id);
                }
            }
        }
        if bomb.left > 0.0 {
            self.bombs.push(bomb);
            return;
        }
        let kind = bomb.kind;
        let blast = Blast {
            shooter: bomb.shooter,
            kind: ShotKind::Burst,
            point: bomb.flight.position,
            // Un peu en avant de la surface, pour ne pas partir de dedans.
            from: [0, 1, 2].map(|k| bomb.flight.position[k] + normal[k] * 0.05),
            normal,
            struck: struck.map(|id| (id, kind.blast[0])),
        };
        self.explode(blast, |distance| kind.damage_at(distance), world, shots);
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

    /// Dégâts d'une explosion : ceux de `blast.struck`, puis `damage` selon la
    /// distance pour ceux que rien n'abrite.
    fn explode(
        &mut self,
        blast: Blast,
        damage: impl Fn(f32) -> Option<f32>,
        world: Option<&CollisionMesh>,
        shots: &mut Vec<Shot>,
    ) {
        let mut hits = Vec::new();
        for bot in self.bots.iter_mut().filter(|bot| bot.alive()) {
            let feet = bot.state.position;
            let damage = match blast.struck.filter(|(id, _)| *id == bot.id) {
                Some((_, damage)) => damage,
                None => match damage(body_distance(blast.point, feet)) {
                    Some(damage) if !sheltered(blast.from, feet, world) => damage,
                    _ => continue,
                },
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
                    blast.kind
                } else if blast.kind == ShotKind::Burst {
                    ShotKind::Shard
                } else {
                    ShotKind::Splash
                },
                shooter: blast.shooter,
                from: blast.from,
                to: blast.point,
                // Une cible touchée n'est pas une surface à marquer.
                normal: if blast.struck.is_some() {
                    [0.0; 3]
                } else {
                    blast.normal
                },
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
    /// du serveur qu'il voyait ([`SEEN_UNIT`]) ; 0 : l'instant présent. Une
    /// visée automatique en cours (`abilities`) guide la balle.
    pub fn fire(
        &mut self,
        shooter: u32,
        state: &PlayerState,
        (kit, abilities): (&Kit, &Abilities),
        seen: u32,
        world: Option<&CollisionMesh>,
    ) -> Shot {
        let (origin, look) = aim(state, &kit.mover);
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
        let direction = abilities.visor(kit).and_then(|visor| {
            let targets = targets.iter().copied();
            guided((origin, look), &visor, weapon.range, world, targets)
        });
        let direction = direction.unwrap_or(look);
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
    use crate::abilities::Effect;
    use crate::heroes::{SOLDIER_76, TRACER, TRAINING};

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

    const BOLTS: Bolts = Bolts {
        damage: 20.0,
        speed: 40.0,
        interval: 0.1,
        range: 80.0,
        falloff: [20.0, 40.0],
        far: 0.5,
    };

    fn fighter(feet: [f32; 3]) -> Fighter {
        Fighter {
            id: 1000,
            feet,
            health: 150.0,
            hurt: 0.0,
            down: 0.0,
            back: false,
        }
    }

    /// Le robot armé tire droit devant lui : il met à terre qui s'y tient, qui se
    /// relève ensuite, et laisse celui d'à côté ; un mur abrite.
    #[test]
    fn an_armed_robot_shoots_straight_ahead() {
        let place = Place {
            position: [0.0, 0.0, 10.0],
            yaw: std::f32::consts::PI,
            fires: true,
            still: true,
        };
        let mut arena = Arena::placed(&[place], Some(BOLTS), None);
        let mut player = [fighter([0.0; 3])];
        let (mut worst, mut back, mut bolts) = (0.0f32, false, 0);
        for tick in 1..1200 {
            let shots = arena.step(tick, DT, None, &mut player);
            let kind = |kind| shots.iter().filter(move |shot| shot.kind == kind).count();
            bolts += kind(ShotKind::Bolt);
            worst = worst.max(player[0].hurt);
            back |= player[0].back;
        }
        assert!(bolts as u32 >= SALVO && worst >= 150.0 && back);

        let mut arena = Arena::placed(&[place], Some(BOLTS), None);
        let mut player = [fighter([3.0, 0.0, 0.0])];
        let mut bolts = 0;
        for tick in 1..600 {
            bolts += arena.step(tick, DT, None, &mut player).len();
        }
        assert!(bolts as u32 >= SALVO && arena.bots[0].state.yaw == place.yaw);
        assert_eq!(player[0].hurt, 0.0);

        let wall = [
            [-9.0, 0.0, 5.0],
            [9.0, 0.0, 5.0],
            [9.0, 9.0, 5.0],
            [-9.0, 9.0, 5.0],
        ];
        let wall = CollisionMesh::new(wall.to_vec(), vec![[0, 1, 2], [0, 2, 3]]);
        let mut arena = Arena::placed(&[place], Some(BOLTS), Some(&wall));
        let mut player = [fighter([0.0; 3])];
        for tick in 1..600 {
            arena.step(tick, DT, Some(&wall), &mut player);
        }
        assert_eq!(player[0].hurt, 0.0);
    }

    /// Le champ rend sa vie à qui s'y tient, le temps qu'il dure.
    #[test]
    fn a_field_heals_who_stands_in_it() {
        let Some(Effect::Field(kind)) = SOLDIER_76.abilities[1].as_ref().map(|a| a.effect) else {
            panic!("pas de champ");
        };
        let mut arena = Arena::default();
        let placed = arena.lay(1000, &PlayerState::at([0.0; 3]), &kind, None);
        assert_eq!((placed.kind, placed.to), (ShotKind::Field, [0.0; 3]));
        let far = [kind.radius + 1.0, 0.0, 0.0];
        let mut players = [fighter([1.0, 0.0, 0.0]), fighter(far)];
        players[0].health = 1000.0;
        for player in &mut players {
            player.hurt = 149.0;
        }
        players[0].hurt = 900.0;
        for tick in 1..1000 {
            arena.step(tick, DT, None, &mut players);
        }
        let healed = 900.0 - players[0].hurt;
        assert!((healed - kind.heal * kind.duration).abs() < 0.1, "{healed}");
        assert_eq!(players[1].hurt, 149.0);
    }

    /// La visière guide la balle vers une cible du cône, pas au-delà, et pas
    /// à travers un mur.
    #[test]
    fn a_visor_guides_the_bullet_inside_its_cone() {
        let visor = SOLDIER_76.ultimate.as_ref().unwrap().effect;
        let half = (visor.visor().unwrap().angle * 0.5).to_radians();
        let mut active = Abilities::full(&SOLDIER_76);
        active.state.visor = 1.0;
        let mut arena = Arena::new(1, None, [0.0; 3]);
        let straight = aiming_at(arena.bots[0].state.position);
        let mut hits = |turn: f32, abilities: &Abilities, world: Option<&CollisionMesh>| {
            let state = PlayerState {
                yaw: straight.yaw + turn,
                ..straight
            };
            let shot = arena.fire(1000, &state, (&SOLDIER_76, abilities), 0, world);
            shot.hit.is_some()
        };
        let idle = Abilities::full(&SOLDIER_76);
        assert!(hits(half * 0.8, &active, None));
        assert!(!hits(half * 0.8, &idle, None));
        assert!(!hits(half * 1.2, &active, None));
        let wall = [
            [-9.0, 0.0, 2.0],
            [9.0, 0.0, 2.0],
            [9.0, 9.0, 2.0],
            [-9.0, 9.0, 2.0],
        ];
        let wall = CollisionMesh::new(wall.to_vec(), vec![[0, 1, 2], [0, 2, 3]]);
        assert!(!hits(half * 0.8, &active, Some(&wall)));
    }

    #[test]
    fn a_bot_falls_then_comes_back() {
        let mut arena = Arena::new(1, None, [0.0; 3]);
        let shooter = aiming_at(arena.bots[0].state.position);
        let shots: Vec<Shot> = (0..11)
            .map(|_| arena.fire(1000, &shooter, (&TRAINING, &Abilities::default()), 0, None))
            .collect();
        let damage: u16 = shots.iter().filter_map(|s| s.hit).map(|h| h.damage).sum();
        assert_eq!(damage, BOT_HEALTH);
        assert!(shots[9].hit.unwrap().killed && shots[8].hit.is_some_and(|h| !h.killed));
        assert_eq!(shots[10].hit, None, "à terre, on ne le touche plus");
        assert!(shots.windows(2).all(|w| w[1].number == w[0].number + 1));
        let steps = (0..1000)
            .take_while(|tick| {
                arena.step(*tick, DT, None, &mut []);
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
            let shots = arena.step(tick, DT, world, &mut []);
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
            arena.step(tick, DT, None, &mut []);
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
            arena.step(tick, DT, None, &mut []);
            places.push(arena.bots[0].state.position);
        }
        let judge = |back: usize| {
            let mut arena = arena.clone();
            let shooter = aiming_at(places[59 - back]);
            let seen = ((60 - back) as f64 * SEEN_UNIT) as u32;
            arena
                .fire(
                    1000,
                    &shooter,
                    (&TRAINING, &Abilities::default()),
                    seen,
                    None,
                )
                .hit
        };
        assert!(judge(0).is_some());
        assert!(judge(12).is_some(), "0,2 s de retard");
        assert!(judge(40).is_none(), "0,6 s : refusé");
        // Sans indication, l'instant présent : viser le passé rate.
        let shooter = aiming_at(places[59 - 25]);
        let mut now = arena.clone();
        assert_eq!(
            now.fire(1000, &shooter, (&TRAINING, &Abilities::default()), 0, None)
                .hit,
            None
        );
    }

    /// Bombe de Tracer lancée sur `target`, jusqu'à l'explosion.
    fn bombed(arena: &mut Arena, target: [f32; 3]) -> Vec<Shot> {
        let effect = TRACER.ultimate.as_ref().unwrap().effect;
        let bomb = effect.bomb().unwrap();
        let shooter = aiming_at(target);
        let mut shots = vec![arena.throw(1000, &shooter, &bomb, &Mover::COMMON)];
        for tick in 1..400 {
            shots.extend(arena.step(tick, DT, None, &mut []));
        }
        shots
    }

    #[test]
    fn a_bomb_sticks_to_a_target_and_then_blows_up() {
        let mut arena = Arena::new(1, None, [0.0; 3]);
        // Un peu au-dessus, pour la chute.
        let [x, y, z] = arena.bots[0].state.position;
        let shots = bombed(&mut arena, [x, y + 0.7, z]);
        let kinds: Vec<ShotKind> = shots.iter().map(|shot| shot.kind).collect();
        assert_eq!(kinds, [ShotKind::Throw, ShotKind::Stick, ShotKind::Burst]);
        assert_eq!(shots[1].hit.unwrap().target, arena.bots[0].id);
        assert!(shots[2].hit.unwrap().killed);
    }

    #[test]
    fn a_bomb_on_the_ground_spares_those_far_away() {
        let mut arena = Arena::new(1, None, [0.0; 3]);
        let shots = bombed(&mut arena, [0.0, -0.8, -3.0]);
        let kinds: Vec<ShotKind> = shots.iter().map(|shot| shot.kind).collect();
        assert_eq!(kinds, [ShotKind::Throw, ShotKind::Stick, ShotKind::Burst]);
        assert!(shots.iter().all(|shot| shot.hit.is_none()));
        assert_eq!(shots[1].normal, [0.0, 1.0, 0.0]);
    }
}
