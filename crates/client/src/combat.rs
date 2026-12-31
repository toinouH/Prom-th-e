// SPDX-License-Identifier: MIT
//! Le tir vu par le joueur : balles, roquettes, impacts, arme en main,
//! réticule, munitions, capacités et vie des cibles.
//!
//! Le joueur voit partir ses balles tout de suite ([`Combat::fired`], d'après
//! ce qu'il a à l'écran) ; les touches ne s'affichent qu'une fois jugées
//! ([`Combat::judged`]), par le serveur ou, hors ligne, par [`Offline`], qui
//! fait vivre les robots ici avec le même code.

use std::collections::HashMap;
use std::sync::Arc;

use bevy::prelude::*;
use bevy::text::FontSize;
use client_assets::model::{MeshPart, ModelMesh, Vertex};
use client_assets::rig::{self, ARM, HEAD, LEG, PELVIS, Rig, SEGMENTS, TORSO};
use client_audio::{HeroSounds, Play, Sound};
use client_game::{GameWorld, LocalPlayer, Prediction, RemoteEntity};
use client_net::game::{Appearance, EntityState, GameEvent, Shot, ShotKind, WeaponState};
use client_render::{ModelCamera, ModelInstance, PartMaterial, Shown};
use promethee_sim::PlayerState;
use promethee_sim::abilities::{Abilities, Ability, Effect};
use promethee_sim::arena::{Arena, BOT_HEALTH, BOT_HERO, Fighter};
use promethee_sim::bomb::{Bomb, Flight};
use promethee_sim::collision::CollisionMesh;
use promethee_sim::combat::{aim, guided, trace};
use promethee_sim::heroes::{self, Kit, Rockets, SOLDIER_76, Ultimate, UltimateEffect};

use crate::anim::{Cast, Firing, RECENT};
use crate::effects::Effects;
use crate::fx::Playback;
use crate::gear::{self, Hands, Status};
use crate::menu::Fonts;
use crate::sandbox::MapWorld;
use crate::sim::{Game, HeroModel, SimulationSet};

/// Durée d'affichage d'une balle, d'un éclat et d'une marque, en secondes.
const TRACER: f64 = 0.06;
const SPARK: f64 = 0.07;
/// Durée d'une explosion affichée, en secondes.
const BLAST: f64 = 0.35;
/// Durée de l'éclair au canon, en secondes, et taille, en mètres.
const FLASH: f64 = 0.05;
const FLASH_SIZE: f32 = 0.45;
/// Durée de l'explosion d'une bombe, en secondes.
const BURST: f64 = 0.55;
/// Pas du vol d'une bombe affichée, en secondes.
const FLIGHT_STEP: f64 = 1.0 / 62.5;
/// Une bombe jamais jugée finit par disparaître, en secondes.
const FORGOTTEN: f64 = 12.0;
/// Largeur d'une balle texturée, en mètres.
const BULLET_WIDTH: f32 = 0.09;
/// Au-delà, plus aucun mouvement de tir en cours, en secondes.
const SETTLED: f64 = 2.0;

/// Attente de l'explosion jugée, une fois la roquette arrivée.
const PATIENCE: f64 = 0.5;
const MARK: f64 = 12.0;
/// Marques gardées au plus.
const MAX_MARKS: usize = 48;
/// Durée de la confirmation d'une touche, en secondes.
const CONFIRM: f64 = 0.18;
/// Durée du rouge aux bords de l'écran, en secondes.
const WOUND: f64 = 0.5;
/// Chute d'une cible, puis disparition, en secondes.
const FALL: f64 = 0.35;
const GONE: f64 = 1.2;
/// Tireur local hors ligne (les entités ont des identifiants plus petits).
const OFFLINE_SHOOTER: u32 = u32::MAX;
/// Vitesse affichée des roquettes des autres, en m/s.
const ROCKET_SPEED: f32 = match SOLDIER_76.rockets {
    Some(rockets) => rockets.speed,
    None => 45.0,
};
/// Vitesse affichée des balles des robots, en m/s : celle de leur arme.
const BOLT_SPEED: f32 = 35.0;
/// Place de l'ultime parmi les capacités ([`Cast`]).
const ULTIMATE: usize = 2;
/// Bombe des autres joueurs : la même qu'ici, faute de connaître leurs réglages.
const OTHERS_BOMB: Bomb = match &heroes::TRACER.ultimate {
    Some(Ultimate {
        effect: UltimateEffect::Bomb(bomb),
        ..
    }) => *bomb,
    _ => panic!("Tracer a une bombe"),
};
/// Bout du canon dans le repère de la vue (droite, haut, avant), en mètres.
const MUZZLE: Vec3 = Vec3::new(0.15, -0.14, 0.72);

/// Robots simulés chez le joueur quand il n'y a pas de serveur.
#[derive(Resource)]
pub struct Offline {
    /// Robots demandés, placés à l'entrée dans la carte.
    pub bots: usize,
    /// Où le joueur se relève.
    pub home: PlayerState,
    /// Secondes avant qu'il se relève ; 0 : debout.
    pub down: f32,
    arena: Arena,
    tick: u32,
    announced: Vec<u16>,
}

impl Offline {
    pub fn new(bots: usize) -> Self {
        Self {
            bots,
            home: PlayerState::at([0.0; 3]),
            down: 0.0,
            arena: Arena::default(),
            tick: 0,
            announced: Vec::new(),
        }
    }

    /// Place les robots, là où la carte le dit ou autour du joueur ; renvoie
    /// l'arme de celui-ci.
    pub fn enter(&mut self, kit: &Kit, world: Option<&MapWorld>) -> WeaponState {
        let mesh = world.map(|world| world.mesh.as_ref());
        let (spawn, yaw) = world.map_or(([0.0; 3], 0.0), |world| (world.spawn, world.yaw));
        self.home = PlayerState {
            yaw,
            ..PlayerState::at(spawn)
        };
        // Zéro robot demandé : aucun, même si la carte a les siens.
        let range = world.and_then(|world| world.range.as_ref());
        self.arena = match range.filter(|_| self.bots > 0) {
            Some(range) => range.arena(mesh),
            None => Arena::new(self.bots, mesh, spawn),
        };
        info!("robots d'entraînement : {}", self.arena.bots.len());
        WeaponState::full(&kit.weapon)
    }

    /// Un pas : tir éventuel du joueur, puis robots. Les nouvelles prennent
    /// le même chemin que celles d'un serveur. Renvoie ce que le joueur y gagne
    /// ou y perd.
    pub fn step(
        &mut self,
        (kit, abilities, state, done): (&Kit, &Abilities, &PlayerState, &Prediction),
        dt: f32,
        world: Option<&CollisionMesh>,
        events: &mut Vec<GameEvent>,
    ) -> Judged {
        let mut earned = 0.0;
        if done.fired.bullet {
            let seen = done.command.seen;
            let gear = (kit, abilities);
            let shot = self.arena.fire(OFFLINE_SHOOTER, state, gear, seen, world);
            earned += shot.charge();
            events.push(GameEvent::Shot(shot));
        }
        let ultimate = kit.ultimate.as_ref().filter(|_| done.fired.ultimate);
        if let Some(bomb) = ultimate.and_then(|ultimate| ultimate.effect.bomb()) {
            self.arena.throw(OFFLINE_SHOOTER, state, &bomb, &kit.mover);
        }
        if let Some(rockets) = kit.rockets.as_ref().filter(|_| done.fired.rocket) {
            self.arena
                .launch(OFFLINE_SHOOTER, state, rockets, &kit.mover, world);
        }
        let laid = kit.abilities.iter().flatten();
        let mut laid = laid.filter(|ability| ability.button == done.fired.ability);
        if let Some(Effect::Field(field)) = laid.next().map(|ability| ability.effect) {
            let shot = self.arena.lay(OFFLINE_SHOOTER, state, &field, world);
            events.push(GameEvent::Shot(shot));
        }
        self.tick += 1;
        let mut fighter = [Fighter {
            id: OFFLINE_SHOOTER,
            feet: state.position,
            health: kit.health,
            hurt: abilities.state.hurt,
            down: self.down,
            back: false,
        }];
        let blasts = self.arena.step(self.tick, dt, world, &mut fighter);
        let [fighter] = fighter;
        self.down = fighter.down;
        let own = blasts.iter().filter(|shot| shot.shooter == OFFLINE_SHOOTER);
        earned += own.map(Shot::charge).sum::<f32>();
        events.extend(blasts.into_iter().map(GameEvent::Shot));
        let first = self.announced.is_empty();
        self.announced.resize(self.arena.bots.len(), 0);
        for (bot, announced) in self.arena.bots.iter().zip(&mut self.announced) {
            if first {
                events.push(GameEvent::EntitySpawned {
                    id: bot.id,
                    appearance: Appearance {
                        hero: BOT_HERO.into(),
                        skin: None,
                    },
                });
            }
            events.push(GameEvent::EntityMoved {
                id: bot.id,
                tick: self.tick,
                state: EntityState {
                    position: bot.state.position,
                    yaw: bot.state.yaw,
                    crouch: 0.0,
                },
            });
            if first || *announced != bot.health {
                *announced = bot.health;
                events.push(GameEvent::EntityHealth {
                    id: bot.id,
                    health: bot.health,
                    max: BOT_HEALTH,
                });
            }
        }
        Judged {
            earned,
            hurt: fighter.hurt,
            back: fighter.back,
        }
    }
}

/// Ce qu'un pas hors ligne fait au joueur.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Judged {
    /// Charge ultime gagnée.
    pub earned: f32,
    /// Points de vie perdus, au total.
    pub hurt: f32,
    /// Il se relève : à replacer en [`Offline::home`].
    pub back: bool,
}

#[derive(Clone, Copy, Debug)]
struct Trail {
    /// `None` : le joueur.
    shooter: Option<u32>,
    from: Vec3,
    to: Vec3,
    at: f64,
}

#[derive(Clone, Copy, Debug)]
struct Mark {
    point: Vec3,
    normal: Vec3,
    /// Facteur de taille : 1 pour une balle.
    size: f32,
    at: f64,
}

/// Une roquette affichée, jusqu'à son explosion.
#[derive(Clone, Copy, Debug)]
struct Flying {
    /// Une balle de robot, pas une roquette.
    bolt: bool,
    /// `None` : celle du joueur.
    shooter: Option<u32>,
    from: Vec3,
    to: Vec3,
    speed: f32,
    at: f64,
}

/// Un champ de soins affiché.
#[derive(Clone, Copy, Debug)]
struct Glow {
    center: Vec3,
    radius: f32,
    until: f64,
}

/// Une bombe affichée, de son lancer à son explosion.
#[derive(Clone, Copy, Debug)]
struct Lobbed {
    /// `None` : celle du joueur.
    shooter: Option<u32>,
    kind: Bomb,
    flight: Flight,
    /// Du point de départ jugé, les yeux, à la main qui la lance.
    hand: Vec3,
    at: f64,
    /// Instant où en est `flight`.
    until: f64,
    /// Collée : depuis quand, et sur quelle cible.
    stuck: Option<(f64, Option<(u32, Vec3)>)>,
}

impl Lobbed {
    /// Position affichée : le vol, un peu après son dernier pas.
    fn shown(&self, now: f64) -> Vec3 {
        let place = Vec3::from(self.flight.position);
        if self.stuck.is_some() {
            return place;
        }
        let ahead = (now - self.until).clamp(0.0, FLIGHT_STEP) as f32;
        let away = 1.0 - ((now - self.at) as f32 / 0.25).clamp(0.0, 1.0);
        place + Vec3::from(self.flight.velocity) * ahead + self.hand * away
    }
}

/// Une explosion affichée.
#[derive(Clone, Copy, Debug)]
struct Blast {
    point: Vec3,
    /// Rayon de la boule, en mètres.
    radius: f32,
    /// D'une bombe, et non d'une roquette.
    bomb: bool,
    at: f64,
}

/// Dernière touche confirmée.
#[derive(Clone, Copy, Debug)]
struct Confirmed {
    at: f64,
    head: bool,
    killed: bool,
}

/// Derniers tirs d'un personnage : roquettes ou non, et quand, le plus récent
/// d'abord.
#[derive(Clone, Copy, Debug)]
struct Fired {
    rocket: bool,
    at: [f64; RECENT],
}

/// Effets du tir en cours d'affichage.
#[derive(Resource, Default)]
pub struct Combat {
    /// Sons à jouer, vidés à chaque image (`sounds.rs`).
    pub sounds: Vec<Play>,
    /// Enregistrements du héros joué, s'il en a.
    pub voice: Option<Arc<HeroSounds>>,
    trails: Vec<Trail>,
    marks: Vec<Mark>,
    rockets: Vec<Flying>,
    /// Effets des capacités, et celle qui dure encore.
    playback: Playback,
    lasting: Option<usize>,
    bombs: Vec<Lobbed>,
    blasts: Vec<Blast>,
    fields: Vec<Glow>,
    /// Dernière fois que le joueur a été touché.
    struck: f64,
    confirmed: Option<Confirmed>,
    /// Derniers tirs de chacun (`None` : le joueur).
    shots: HashMap<Option<u32>, Fired>,
    /// Dernière capacité du joueur, et quand (son âge n'est pas tenu à jour).
    cast: Option<(Cast, f64)>,
    /// Effets du héros de chacun, et bouts de ses canons affichés.
    styles: HashMap<Option<u32>, Arc<Effects>>,
    muzzles: HashMap<Option<u32>, Vec<Vec3>>,
    pub downed: u32,
    /// Début du rechargement en cours.
    reload_at: Option<f64>,
    /// Bouts des canons affichés, repère de la vue (+X : à gauche).
    muzzle: Vec<Vec3>,
    /// Passage à la marche, de 0 à 1.
    moving: f32,
    /// Passage à la course, de 0 à 1.
    run: f32,
    /// Dernière image où l'arme a été dessinée.
    drawn_at: f64,
    models: Option<Models>,
}

impl Combat {
    /// Recul de l'arme du joueur, de 1 à 0.
    pub fn kick(&self, now: f64) -> f32 {
        let shot = self.shot(None, now);
        shot.map_or(0.0, |shot| {
            let shares = shot.shares(0.1).into_iter();
            shares.map(|(part, weight)| (1.0 - part) * weight).sum()
        })
    }

    /// Dernière capacité du joueur, si elle se voit encore.
    pub fn cast(&self, now: f64) -> Option<Cast> {
        let (cast, at) = self.cast?;
        let age = (now - at) as f32;
        (age < SETTLED as f32 + cast.length.unwrap_or(0.0)).then_some(Cast { age, ..cast })
    }

    /// Le joueur se sert de la capacité du bouton `button`, en allant vers
    /// `toward` (repère du personnage, +X : gauche), de `from` à `to`.
    pub fn used(&mut self, kit: &Kit, button: u16, toward: Vec3, [from, to]: [Vec3; 2], now: f64) {
        let place =
            |ability: &Option<Ability>| ability.as_ref().is_some_and(|a| a.button == button);
        let Some(slot) = kit.abilities.iter().position(place) else {
            return;
        };
        let effect = kit.abilities[slot].as_ref().map(|ability| ability.effect);
        let (length, reach) = match effect {
            Some(Effect::Rewind { duration, .. }) => (Some(duration), 1.0),
            Some(Effect::Dash { distance }) => (None, from.distance(to) / distance.max(0.01)),
            Some(Effect::Field(_)) | None => (None, 1.0),
        };
        match effect {
            Some(Effect::Rewind { .. }) => self.say(Sound::Rewind),
            // Il s'entend là où il est posé.
            Some(Effect::Field(_)) => {}
            _ => self.say(Sound::Dash),
        }
        let cast = Cast {
            slot,
            age: 0.0,
            toward: toward.normalize_or(Vec3::Z),
            length,
            reach: reach.min(1.0),
        };
        self.cast = Some((cast, now));
        let style = self.styles.get(&None);
        if let Some(fx) = style.and_then(|style| style.abilities.as_ref()) {
            self.playback.start(fx, slot, [from, to], now);
        }
        self.lasting = length.map(|_| slot);
    }

    fn note(&mut self, who: Option<u32>, rocket: bool, now: f64) {
        let last = self.shots.get(&who).filter(|last| last.rocket == rocket);
        let mut at = last.map_or([f64::NEG_INFINITY; RECENT], |last| last.at);
        at.rotate_right(1);
        at[0] = now;
        self.shots.insert(who, Fired { rocket, at });
    }

    /// Derniers tirs de ce personnage, s'ils sont récents.
    pub fn shot(&self, who: Option<u32>, now: f64) -> Option<Firing> {
        let Fired { rocket, at } = *self.shots.get(&who)?;
        let ages = at.map(|at| (now - at).max(0.0) as f32);
        (f64::from(ages[0]) < SETTLED).then_some(Firing { rocket, ages })
    }

    /// Effets que montrent les tirs de ce personnage.
    pub fn dress(&mut self, who: Option<u32>, effects: Option<&Arc<Effects>>) {
        match effects {
            Some(effects) => self.styles.insert(who, effects.clone()),
            None => self.styles.remove(&who),
        };
    }

    /// Bouts des canons de ce personnage, à cette image.
    pub fn aim_from(&mut self, who: Option<u32>, muzzles: Vec<Vec3>) {
        self.muzzles.insert(who, muzzles);
    }

    /// Avancée du rechargement du joueur, de 0 à 1. Elle suit l'horloge de
    /// l'affichage : la simulation, elle, avance par pas.
    pub fn reload(&mut self, player: &LocalPlayer, now: f64) -> Option<f32> {
        let length = player.kit.weapon.reload;
        let left = player.weapon.map_or(0.0, |weapon| weapon.reload);
        if left <= 0.0 || length <= 0.0 {
            self.reload_at = None;
            return None;
        }
        let simulated = now - f64::from(length - left);
        let start = self
            .reload_at
            .filter(|start| (start - simulated).abs() < 0.1)
            .unwrap_or(simulated);
        self.reload_at = Some(start);
        Some(((now - start) as f32 / length).clamp(0.0, 1.0))
    }

    /// Départs des balles affichés, pour un œil et un regard donnés : un par
    /// canon, au moins un.
    fn muzzle(&self, eye: Vec3, look: Vec3) -> Vec<Vec3> {
        let view = view_rotation(look);
        let shown: Vec<Vec3> = self.muzzle.iter().map(|at| eye + view * *at).collect();
        let shown = [Some(&shown), self.muzzles.get(&None)];
        let shown = shown.into_iter().flatten().find(|shown| !shown.is_empty());
        shown.cloned().unwrap_or_else(|| vec![muzzle(eye, look)])
    }

    /// Fusil en blocs d'un personnage sans modèle d'arme, posé en `place`.
    pub fn rifle(&mut self, place: Mat4) -> ModelInstance {
        self.models.get_or_insert_with(Models::new).rifle.at(place)
    }

    /// Une balle du joueur part de `state` : effets immédiats, d'après ce
    /// que montre l'écran.
    pub fn fired(&mut self, state: &PlayerState, game: &GameWorld, now: f64) {
        self.say(Sound::Shot);
        let kit = &game.local.kit;
        let (origin, look) = aim(state, &kit.mover);
        let targets: Vec<_> = game
            .remotes_at(now)
            .filter(|(remote, _)| remote.health.is_some_and(|(health, _)| health > 0))
            .map(|(remote, shown)| (remote.id, shown.position))
            .collect();
        let (range, world) = (kit.weapon.range, game.local.world.as_deref());
        // La même visée que celle du juge.
        let direction = game.local.abilities.visor(kit).and_then(|visor| {
            let targets = targets.iter().copied();
            guided((origin, look), &visor, range, world, targets)
        });
        let direction = direction.unwrap_or(look);
        let impact = trace(origin, direction, range, world, targets);
        let (eye, look) = (Vec3::from(origin), Vec3::from(direction));
        self.note(None, false, now);
        for from in self.muzzle(eye, look) {
            self.add(None, from, impact.point.into(), now);
        }
        if impact.target.is_none() {
            self.mark(impact.point.into(), impact.normal.into(), 1.0, now);
        }
    }

    /// Les roquettes du joueur partent de `state`.
    pub fn launched(&mut self, state: &PlayerState, rockets: &Rockets, game: &GameWorld, now: f64) {
        let (origin, direction) = aim(state, &game.local.kit.mover);
        let world = game.local.world.as_deref();
        let end = trace(origin, direction, rockets.range, world, []);
        self.say(Sound::Launch);
        self.note(None, true, now);
        self.rockets.push(Flying {
            bolt: false,
            shooter: None,
            from: self.muzzle(origin.into(), direction.into())[0],
            to: end.point.into(),
            speed: rockets.speed,
            at: now,
        });
    }

    /// La bombe du joueur part de `state`.
    pub fn thrown(&mut self, state: &PlayerState, bomb: Bomb, game: &GameWorld, now: f64) {
        let (origin, direction) = aim(state, &game.local.kit.mover);
        let hand = self.muzzle(origin.into(), direction.into())[0] - Vec3::from(origin);
        self.lob(None, bomb, bomb.thrown(origin, direction), hand, now);
    }

    /// Le joueur déclenche son ultime : le geste et son bruit.
    pub fn unleashed(&mut self, now: f64) {
        self.say(Sound::Throw);
        let cast = Cast {
            slot: ULTIMATE,
            age: 0.0,
            toward: Vec3::Z,
            length: None,
            reach: 1.0,
        };
        self.cast = Some((cast, now));
    }

    fn lob(&mut self, shooter: Option<u32>, kind: Bomb, flight: Flight, hand: Vec3, now: f64) {
        self.bombs.push(Lobbed {
            shooter,
            kind,
            flight,
            hand,
            at: now,
            until: now,
            stuck: None,
        });
    }

    /// Fait avancer les bombes affichées ; collées à une cible, elles la suivent.
    pub fn carry(&mut self, game: &GameWorld, now: f64) {
        self.bombs.retain(|bomb| now - bomb.at < FORGOTTEN);
        for bomb in &mut self.bombs {
            if let Some((_, Some((id, place)))) = bomb.stuck {
                let alive = |remote: &RemoteEntity| remote.health.is_none_or(|(left, _)| left > 0);
                let mut shown = game.remotes_at(now);
                let target = shown.find(|(remote, _)| remote.id == id && alive(remote));
                if let Some((_, target)) = target {
                    bomb.flight.position = (Vec3::from(target.position) + place).into();
                }
            }
            while bomb.stuck.is_none() && bomb.until + FLIGHT_STEP <= now {
                bomb.until += FLIGHT_STEP;
                let world = game.local.world.as_deref();
                let wall = bomb.kind.fly(&mut bomb.flight, FLIGHT_STEP as f32, world);
                if wall.is_some() {
                    bomb.stuck = Some((now, None));
                }
            }
        }
    }

    /// Un son du joueur lui-même.
    fn say(&mut self, sound: Sound) {
        self.sounds.push(Play {
            sound,
            at: None,
            own: true,
        });
    }

    fn say_at(&mut self, sound: Sound, at: [f32; 3], own: bool) {
        let at = Some(Vec3::from(at));
        self.sounds.push(Play { sound, at, own });
    }

    /// Un tir jugé : confirmation pour le joueur, effets pour les autres.
    pub fn judged(&mut self, shot: &Shot, game: &GameWorld, now: f64) {
        let own = shot.shooter == OFFLINE_SHOOTER || Some(shot.shooter) == game.local.id;
        match shot.kind {
            ShotKind::Bullet => {
                if !own {
                    self.say_at(Sound::Shot, shot.from, own);
                }
                if shot.hit.is_none() && shot.normal != [0.0; 3] {
                    self.say_at(Sound::Impact, shot.to, own);
                }
            }
            ShotKind::Launch if !own => self.say_at(Sound::Launch, shot.from, own),
            ShotKind::Bolt => self.say_at(Sound::Shot, shot.from, own),
            ShotKind::Strike => self.say_at(Sound::Impact, shot.to, own),
            ShotKind::Field => {
                let [radius, length, _] = shot.normal;
                self.say_at(Sound::Field, shot.to, false);
                self.fields.push(Glow {
                    center: shot.to.into(),
                    radius,
                    until: now + f64::from(length),
                });
            }
            ShotKind::Throw if !own => self.say_at(Sound::Throw, shot.from, own),
            ShotKind::Stick => self.say_at(Sound::Stick, shot.to, own),
            ShotKind::Blast => self.say_at(Sound::Blast, shot.to, own),
            ShotKind::Burst => self.say_at(Sound::Burst, shot.to, own),
            _ => {}
        }
        let me = game.local.id.unwrap_or(OFFLINE_SHOOTER);
        if shot.kind == ShotKind::Strike {
            // La balle affichée la plus proche de son but s'arrête là.
            let near = |bolt: &Flying| bolt.bolt && bolt.shooter == Some(shot.shooter);
            if let Some(index) = self.rockets.iter().position(near) {
                self.rockets.remove(index);
            }
            if shot.hit.is_some_and(|hit| hit.target == me) {
                self.struck = now;
            }
        }
        if shot.kind == ShotKind::Blast {
            // Une explosion ne se voit que jugée : c'est elle qui blesse.
            let shooter = (!own).then_some(shot.shooter);
            if let Some(index) = self
                .rockets
                .iter()
                .position(|r| !r.bolt && r.shooter == shooter)
            {
                self.rockets.remove(index);
            }
            self.blasts.push(Blast {
                point: shot.to.into(),
                radius: 1.6,
                bomb: false,
                at: now,
            });
            self.mark(shot.to.into(), shot.normal.into(), 6.0, now);
        }
        let shooter = (!own).then_some(shot.shooter);
        let to = Vec3::from(shot.to);
        match shot.kind {
            ShotKind::Throw if !own => {
                let velocity = (to - Vec3::from(shot.from)).into();
                let flight = Flight {
                    position: shot.from,
                    velocity,
                };
                self.lob(shooter, OTHERS_BOMB, flight, Vec3::NEG_Y * 0.2, now);
            }
            ShotKind::Stick => {
                let place = shot.hit.map(|hit| {
                    let target = game
                        .remotes_at(now)
                        .find(|(remote, _)| remote.id == hit.target);
                    let feet = target.map_or(to, |(_, target)| target.position.into());
                    (hit.target, to - feet)
                });
                let flying = |bomb: &&mut Lobbed| bomb.shooter == shooter;
                if let Some(bomb) = self.bombs.iter_mut().find(flying) {
                    bomb.flight.position = shot.to;
                    bomb.stuck = Some((now, place));
                }
            }
            ShotKind::Burst => {
                let index = self.bombs.iter().position(|bomb| bomb.shooter == shooter);
                let bomb = index.map(|index| self.bombs.remove(index));
                self.blasts.push(Blast {
                    point: to,
                    radius: bomb.map_or(OTHERS_BOMB, |bomb| bomb.kind).radii[1],
                    bomb: true,
                    at: now,
                });
                self.mark(to, shot.normal.into(), 12.0, now);
            }
            _ => {}
        }
        if own {
            if let Some(hit) = shot.hit {
                self.downed += u32::from(hit.killed);
                self.say(match (hit.killed, hit.head) {
                    (true, _) => Sound::Downed,
                    (false, true) => Sound::Headshot,
                    (false, false) => Sound::Hit,
                });
                self.confirmed = Some(Confirmed {
                    at: now,
                    head: hit.head,
                    killed: hit.killed,
                });
            }
            return;
        }
        let who = Some(shot.shooter);
        if matches!(shot.kind, ShotKind::Bullet | ShotKind::Launch) {
            self.note(who, shot.kind == ShotKind::Launch, now);
        }
        let from = self.muzzles.get(&who).filter(|from| !from.is_empty());
        let from = from.cloned();
        let from = from.unwrap_or_else(|| vec![Vec3::from(shot.from) - Vec3::Y * 0.2]);
        let to = Vec3::from(shot.to);
        match shot.kind {
            ShotKind::Bullet => {
                for from in from {
                    self.add(who, from, to, now);
                }
                if shot.hit.is_none() {
                    self.mark(to, shot.normal.into(), 1.0, now);
                }
            }
            ShotKind::Launch => self.rockets.push(Flying {
                bolt: false,
                shooter: Some(shot.shooter),
                from: from[0],
                to,
                speed: ROCKET_SPEED,
                at: now,
            }),
            ShotKind::Bolt => self.rockets.push(Flying {
                bolt: true,
                shooter: Some(shot.shooter),
                from: shot.from.into(),
                to,
                speed: BOLT_SPEED,
                at: now,
            }),
            ShotKind::Strike => self.mark(to, shot.normal.into(), 1.0, now),
            _ => {}
        }
    }

    fn add(&mut self, shooter: Option<u32>, from: Vec3, to: Vec3, now: f64) {
        self.trails.push(Trail {
            shooter,
            from,
            to,
            at: now,
        });
    }

    fn mark(&mut self, point: Vec3, normal: Vec3, size: f32, now: f64) {
        if normal == Vec3::ZERO {
            return; // rien touché
        }
        if self.marks.len() >= MAX_MARKS {
            self.marks.remove(0);
        }
        self.marks.push(Mark {
            point,
            normal,
            size,
            at: now,
        });
    }

    /// Effets et, en vue à la première personne, arme en main.
    pub fn instances(
        &mut self,
        camera: &ModelCamera,
        player: &LocalPlayer,
        hero: Option<&HeroModel>,
        first_person: bool,
        now: f64,
        out: &mut Vec<ModelInstance>,
    ) {
        let kick = self.kick(now);
        let reload = self.reload(player, now);
        let shot = self.shot(None, now);
        self.dress(None, hero.and_then(|hero| hero.effects.as_ref()));
        self.voice = hero.and_then(|hero| hero.sounds.clone());
        self.shots.retain(|_, shot| now - shot.at[0] < SETTLED);
        self.trails.retain(|t| now - t.at < TRACER);
        self.marks.retain(|m| now - m.at < MARK);
        let feet = Vec3::from(player.predicted.position);
        let over = self.lasting.take_if(|_| !player.abilities.rewinding());
        if over.is_some() {
            self.say(Sound::Return);
        }
        let style = self.styles.get(&None);
        let fx = style.and_then(|style| style.abilities.as_ref());
        if let (Some(slot), Some(fx)) = (over, fx) {
            self.playback.end(fx, slot, feet, now);
        }
        self.playback
            .draw((camera.eye, first_person), feet, now, out);
        self.blasts
            .retain(|blast| now - blast.at < if blast.bomb { BURST } else { BLAST });
        self.rockets.retain(|r| {
            let flight = r.from.distance(r.to) / r.speed;
            now - r.at < f64::from(flight) + PATIENCE
        });
        let models = self.models.get_or_insert_with(Models::new);
        for mark in &self.marks {
            let turn = Quat::from_rotation_arc(Vec3::Y, mark.normal);
            let lifted = mark.point + mark.normal * 0.004;
            let size = Vec3::splat(mark.size);
            out.push(
                models
                    .mark
                    .at(Mat4::from_scale_rotation_translation(size, turn, lifted)),
            );
            if mark.size == 1.0 && now - mark.at < SPARK {
                let size = Vec3::splat(0.05);
                out.push(models.light.at(Mat4::from_scale_rotation_translation(
                    size,
                    turn,
                    mark.point + mark.normal * 0.03,
                )));
            }
        }
        for trail in &self.trails {
            let path = trail.to - trail.from;
            let Some(direction) = path.try_normalize() else {
                continue;
            };
            // Un trait qui file vers l'impact.
            let part = ((now - trail.at) / TRACER) as f32;
            let length = (path.length() * 0.5).min(12.0);
            // Tout le trait reste entre le canon et l'impact.
            let run = (path.length() - length) * part.clamp(0.0, 1.0);
            let style = self.styles.get(&trail.shooter);
            let (tail, head) = (trail.from + direction * run, run + length);
            let head = trail.from + direction * head;
            if let Some(bullet) =
                style.and_then(|style| style.bullet(camera.eye, tail, head, BULLET_WIDTH))
            {
                out.push(bullet);
                continue;
            }
            let middle = trail.from + direction * (length * 0.5 + run);
            out.push(models.light.at(Mat4::from_scale_rotation_translation(
                Vec3::new(0.012, 0.012, length),
                Quat::from_rotation_arc(Vec3::Z, direction),
                middle,
            )));
        }
        for rocket in &self.rockets {
            let path = rocket.to - rocket.from;
            let done = (now - rocket.at) as f32 * rocket.speed;
            let Some(direction) = path.try_normalize().filter(|_| done < path.length()) else {
                continue;
            };
            let turn = Quat::from_rotation_arc(Vec3::Z, direction);
            let place = rocket.from + direction * done;
            if rocket.bolt {
                let size = Vec3::new(0.05, 0.05, 0.5);
                let at = Mat4::from_scale_rotation_translation(size, turn, place);
                out.push(models.light.at(at));
                continue;
            }
            let at = Mat4::from_rotation_translation(turn, place);
            let style = self.styles.get(&rocket.shooter);
            let real = style.and_then(|style| style.rocket.as_ref());
            out.push(real.map_or_else(
                || models.rocket.at(at),
                |real| real.flying(at, now - rocket.at),
            ));
            // Flamme, de plus en plus mince vers l'arrière.
            for index in 0..4u8 {
                let back = 0.25 + 0.28 * f32::from(index);
                let thick = 0.09 - 0.02 * f32::from(index);
                out.push(models.light.at(Mat4::from_scale_rotation_translation(
                    Vec3::new(thick, thick, 0.26),
                    turn,
                    place - direction * back.min(done),
                )));
            }
        }
        self.fields.retain(|field| now < field.until);
        for field in &self.fields {
            // Il s'éteint en une demi-seconde.
            let left = ((field.until - now) * 2.0).clamp(0.0, 1.0) as f32;
            let steps = models.field.len();
            let step = (((1.0 - left) * steps as f32) as usize).min(steps - 1);
            let size = Vec3::new(field.radius, 1.0, field.radius);
            let at = Mat4::from_scale_rotation_translation(size, Quat::IDENTITY, field.center);
            out.push(models.field[step].at(at));
        }
        for bomb in &self.bombs {
            let place = bomb.shown(now);
            let turn = Quat::from_rotation_y((now - bomb.at) as f32 * 9.0);
            let turn = if bomb.stuck.is_some() {
                Quat::IDENTITY
            } else {
                turn
            };
            out.push(models.bomb.at(Mat4::from_rotation_translation(turn, place)));
            // Collée, elle clignote de plus en plus vite.
            let since = bomb.stuck.map_or(0.0, |(at, _)| (now - at) as f32);
            let part = (since / bomb.kind.fuse.max(0.1)).clamp(0.0, 1.0);
            let beat = (since * (4.0 + 10.0 * part) * std::f32::consts::TAU).cos();
            // Un cœur vif, et un halo pâle.
            for (step, wide) in [(1, 0.07), (6, 0.16)] {
                let size = wide * (1.0 + (0.3 + 0.9 * part) * (0.5 + 0.5 * beat));
                let size = Vec3::splat(size);
                let glow = Mat4::from_scale_rotation_translation(size, Quat::IDENTITY, place);
                out.push(models.burst[step].at(glow));
            }
        }
        for blast in &self.blasts {
            // La boule grossit vite, puis s'éteint.
            let (steps, length) = if blast.bomb {
                (&models.burst, BURST)
            } else {
                (&models.blast, BLAST)
            };
            let part = ((now - blast.at) / length).clamp(0.0, 0.999) as f32;
            let radius = blast.radius * (1.0 - (1.0 - part).powi(3)) + 0.2;
            let step = (part * steps.len() as f32) as usize;
            let place = Mat4::from_scale_rotation_translation(
                Vec3::splat(radius),
                Quat::IDENTITY,
                blast.point,
            );
            out.push(steps[step].at(place));
        }
        self.muzzle.clear();
        if player.weapon.is_none() || !first_person {
            self.flashes(camera, 1.0, now, out);
            return;
        }
        let look = (camera.target - camera.eye).normalize_or(Vec3::Z);
        // En course, l'arme se met en travers et se balance.
        let since = (now - self.drawn_at).clamp(0.0, 0.1) as f32;
        self.drawn_at = now;
        let goal = f32::from(u8::from(player.sprinting));
        self.run += (goal - self.run) * (1.0 - (-14.0 * since).exp());
        let [x, _, z] = player.predicted.velocity;
        let walking = player.predicted.grounded && x.hypot(z) > 1.0;
        let goal = f32::from(u8::from(walking));
        self.moving += (goal - self.moving) * (1.0 - (-10.0 * since).exp());
        let view = view_rotation(look);
        let hands = Hands {
            moving: self.moving,
            sprint: self.run,
            kick,
            reload,
            shot,
            cast: self.cast(now),
            status: status(player),
        };
        let gear =
            hero.and_then(|hero| Some((hero.arms.as_deref()?, hero.weapon.as_deref()?, hero.pair)));
        if let Some((shown, muzzles)) =
            gear.and_then(|gear| gear::first_person(gear, camera, view, hands, now))
        {
            out.extend(shown);
            let world = muzzles.iter().map(|muzzle| camera.eye + view * *muzzle);
            self.aim_from(None, world.collect());
            self.muzzle = muzzles;
            self.flashes(camera, gear::hand_zoom(camera), now, out);
            return;
        }
        // Fusil en blocs. Rechargement : il s'abaisse puis revient.
        let lowered = reload.map_or(0.0, |part| (part.min(1.0 - part) * 5.6).clamp(0.0, 1.0));
        let sway = (now * 11.0).sin() as f32 * 0.012 * self.run;
        let across = Quat::from_rotation_y(0.7 * self.run);
        let offset = Vec3::new(
            0.15 + sway,
            -0.15 - lowered * 0.25 - self.run * 0.05 + sway.abs(),
            0.44 - kick * 0.03,
        );
        let tilt = Quat::from_rotation_x(lowered * 0.6 - kick * 0.03);
        let models = self.models.get_or_insert_with(Models::new);
        out.push(models.rifle.at(Mat4::from_scale_rotation_translation(
            Vec3::splat(0.7),
            view * across * tilt,
            camera.eye + view * mirrored(offset),
        )));
    }

    /// Éclairs au canon des derniers tirs ; ceux du joueur, agrandis de `zoom`.
    fn flashes(&self, camera: &ModelCamera, zoom: f32, now: f64, out: &mut Vec<ModelInstance>) {
        for (who, Fired { at: [at, ..], .. }) in &self.shots {
            let part = ((now - at) / FLASH) as f32;
            let (Some(style), Some(muzzles)) = (self.styles.get(who), self.muzzles.get(who)) else {
                continue;
            };
            if part < 1.0 {
                // Un angle différent à chaque tir.
                let roll = (at * 997.0).fract() as f32 * std::f32::consts::TAU;
                let zoom = if who.is_none() { zoom } else { 1.0 };
                let size = FLASH_SIZE * (0.7 + 0.3 * part) * zoom;
                for muzzle in muzzles {
                    out.extend(style.flash(camera.eye, *muzzle, (size, roll), 1.0 - part));
                }
            }
        }
    }
}

/// Ce qui reste au joueur, pour les écrans de son arme.
pub fn status(player: &LocalPlayer) -> Status {
    let Some(weapon) = player.weapon else {
        return Status::FULL;
    };
    let kit = &player.kit;
    let ability = kit.rockets.as_ref().map_or(1.0, |rockets| {
        1.0 - weapon.rockets / rockets.cooldown.max(f32::EPSILON)
    });
    Status {
        ammo: f32::from(weapon.ammo) / f32::from(kit.weapon.magazine.max(1)),
        ability,
    }
}

/// (droite, haut, avant) → repère de la vue, où +X est à gauche : comme les
/// héros, l'avant est +Z.
fn mirrored(v: Vec3) -> Vec3 {
    Vec3::new(-v.x, v.y, v.z)
}

fn view_rotation(look: Vec3) -> Quat {
    let yaw = look.x.atan2(look.z);
    let pitch = look.y.clamp(-1.0, 1.0).asin();
    Quat::from_rotation_y(yaw) * Quat::from_rotation_x(-pitch)
}

fn muzzle(eye: Vec3, look: Vec3) -> Vec3 {
    eye + view_rotation(look) * mirrored(MUZZLE)
}

/// Place d'une cible à terre depuis `down` secondes : elle bascule en
/// arrière, puis disparaît (`None`).
pub fn fallen(transform: Mat4, down: f64) -> Option<Mat4> {
    if down > GONE {
        return None;
    }
    let part = (down / FALL).clamp(0.0, 1.0) as f32;
    Some(transform * Mat4::from_rotation_x(-std::f32::consts::FRAC_PI_2 * part * part))
}

/// Modèle d'effet : maillage et matériau, partagés entre ses instances.
struct Model {
    mesh: Arc<ModelMesh>,
    materials: Arc<[PartMaterial]>,
}

impl Model {
    fn at(&self, transform: Mat4) -> ModelInstance {
        ModelInstance {
            shown: Shown::Everywhere,
            pose: None,
            mesh: self.mesh.clone(),
            transform,
            materials: Some(self.materials.clone()),
        }
    }
}

/// Formes simples, faites ici : aucun asset.
struct Models {
    mark: Model,
    light: Model,
    rifle: Model,
    rocket: Model,
    /// Boule de l'explosion, de plus en plus sombre.
    blast: Vec<Model>,
    bomb: Model,
    /// De même, pour une bombe.
    burst: Vec<Model>,
    /// Bord d'un champ de soins d'un mètre de rayon.
    field: Vec<Model>,
}

impl Models {
    fn new() -> Self {
        let tinted = |mesh: Arc<ModelMesh>, color, overlay, additive| Model {
            mesh,
            materials: Arc::from([PartMaterial {
                color,
                base_color: None,
                hidden: false,
                cutout: false,
                second_color: None,
                overlay,
                translucent: None,
                additive,
                occlusion: None,
                occlusion_uv1: false,
                normals: None,
                surface: None,
            }]),
        };
        let model = |mesh, overlay, additive| tinted(Arc::new(mesh), [1.0; 3], overlay, additive);
        let mut light = Shape::default();
        light.block(Vec3::splat(-0.5), Vec3::splat(0.5), [1.0, 0.72, 0.35]);
        let (dark, grey, orange) = ([0.03, 0.035, 0.045], [0.16, 0.17, 0.19], [0.8, 0.3, 0.05]);
        let mut rifle = Shape::default();
        // Corps, canon, chargeur, crosse, poignée, viseur.
        for (low, high, color) in [
            ([-0.025, -0.03, -0.1], [0.025, 0.04, 0.22], grey),
            ([-0.012, 0.0, 0.22], [0.012, 0.024, 0.4], dark),
            ([-0.016, -0.12, 0.06], [0.016, -0.03, 0.12], orange),
            ([-0.018, -0.05, -0.26], [0.018, 0.02, -0.1], dark),
            ([-0.015, -0.11, -0.07], [0.015, -0.03, -0.03], dark),
            ([-0.006, 0.04, 0.0], [0.006, 0.06, 0.06], dark),
        ] {
            rifle.block(low.into(), high.into(), color);
        }
        let mut rocket = Shape::default();
        rocket.block(
            Vec3::new(-0.04, -0.04, -0.14),
            Vec3::new(0.04, 0.04, 0.1),
            grey,
        );
        rocket.block(
            Vec3::new(-0.025, -0.025, 0.1),
            Vec3::new(0.025, 0.025, 0.16),
            orange,
        );
        let fading = |color| -> Vec<Model> {
            let ball = Arc::new(ball(color));
            [0.9f32, 0.75, 0.6, 0.45, 0.32, 0.2, 0.12, 0.06, 0.03]
                .map(|left| tinted(ball.clone(), [left; 3], false, true))
                .into()
        };
        // Un disque épais, cerclé.
        let mut bomb = Shape::default();
        bomb.block(
            Vec3::new(-0.09, -0.045, -0.09),
            Vec3::new(0.09, 0.045, 0.09),
            grey,
        );
        bomb.block(Vec3::splat(-0.055), Vec3::splat(0.055), [0.35, 0.75, 1.0]);
        Self {
            rocket: model(rocket.finish(), false, false),
            blast: fading([1.0, 0.5, 0.18]),
            burst: fading([0.25, 0.6, 1.0]),
            field: {
                let edge = Arc::new(rim([1.0, 0.75, 0.2]));
                [0.5f32, 0.35, 0.2, 0.1]
                    .map(|left| tinted(edge.clone(), [left; 3], false, true))
                    .into()
            },
            bomb: model(bomb.finish(), false, false),
            mark: model(disc(0.045, [0.015; 3]), true, false),
            light: model(light.finish(), false, true),
            rifle: model(rifle.finish(), false, false),
        }
    }
}

/// Robot de secours, quand aucun modèle de héros n'est installé : des pavés à
/// la taille de la zone de touche.
pub fn robot() -> HeroModel {
    let (body, joint, head) = ([0.55, 0.57, 0.6], [0.1, 0.11, 0.13], [0.85, 0.35, 0.08]);
    let mut shape = Shape::default();
    let mut block = |segment, low: [f32; 3], high: [f32; 3], color| {
        shape.segment = segment;
        shape.block(low.into(), high.into(), color);
    };
    block(TORSO, [-0.26, 0.98, -0.16], [0.26, 1.38, 0.16], body);
    block(TORSO, [-0.05, 1.38, -0.05], [0.05, 1.46, 0.05], joint);
    block(PELVIS, [-0.2, 0.8, -0.12], [0.2, 0.98, 0.12], joint);
    block(HEAD, [-0.14, 1.46, -0.14], [0.14, 1.78, 0.14], head);
    block(HEAD, [-0.1, 1.6, 0.14], [0.1, 1.67, 0.16], joint);
    let mut pivots = [Vec3::ZERO; SEGMENTS];
    (pivots[PELVIS], pivots[TORSO], pivots[HEAD]) = (Vec3::Y * 0.9, Vec3::Y * 0.98, Vec3::Y * 1.44);
    for (side, x) in [(0, 1.0), (1, -1.0)] {
        // Pavé centré sur `at`, entre deux hauteurs, décalé vers l'avant.
        let mut limb = |segment, at: f32, [low, high]: [f32; 2], half: f32, front: f32, color| {
            let (at, back) = (at * x, -half);
            let (low, high) = ([at - half, low, back], [at + half, high, half + front]);
            block(segment, low, high, color);
        };
        let (arm, leg) = (ARM + side * 3, LEG + side * 3);
        limb(arm, 0.32, [1.08, 1.36], 0.05, 0.0, joint);
        limb(arm + 1, 0.32, [0.83, 1.08], 0.045, 0.0, body);
        limb(arm + 2, 0.32, [0.74, 0.83], 0.05, 0.0, joint);
        limb(leg, 0.13, [0.48, 0.86], 0.085, 0.0, body);
        limb(leg + 1, 0.13, [0.1, 0.48], 0.07, 0.0, body);
        limb(leg + 2, 0.13, [0.0, 0.1], 0.075, 0.1, joint);
        for (segment, at, height) in [
            (arm, 0.32, 1.33),
            (arm + 1, 0.32, 1.08),
            (arm + 2, 0.32, 0.83),
            (leg, 0.13, 0.86),
            (leg + 1, 0.13, 0.48),
            (leg + 2, 0.13, 0.08),
        ] {
            pivots[segment] = Vec3::new(at * x, height, 0.0);
        }
    }
    let mut mesh = shape.finish();
    mesh.rig = Some(Rig {
        pivots,
        skeleton: None,
    });
    HeroModel {
        sounds: None,
        mesh: Arc::new(mesh),
        materials: None,
        weapon: None,
        pair: false,
        pace: promethee_sim::MOVE_SPEED,
        arms: None,
        effects: None,
    }
}

fn vertex(position: Vec3, normal: Vec3, color: [f32; 3], weight: f32) -> Vertex {
    Vertex {
        position: position.into(),
        normal: normal.into(),
        color,
        uv: [0.0; 2],
        weight,
        uv1: [0.0; 2],
        tangent: [0; 4],
    }
}

#[derive(Default)]
struct Shape {
    mesh: ModelMesh,
    /// Segment du squelette que suivent les pavés suivants.
    segment: usize,
}

impl Shape {
    /// Pavé aux faces planes.
    fn block(&mut self, low: Vec3, high: Vec3, color: [f32; 3]) {
        let (center, half) = ((low + high) * 0.5, (high - low) * 0.5);
        for axis in 0..3 {
            for side in [-1.0, 1.0] {
                let normal =
                    Vec3::from_array(std::array::from_fn(|k| if k == axis { side } else { 0.0 }));
                // Deux côtés de la face, dans l'ordre qui la tourne dehors.
                let u = Vec3::from_array(std::array::from_fn(|k| {
                    f32::from(u8::from(k == (axis + 1) % 3))
                }));
                let v = normal.cross(u);
                let first = self.mesh.vertices.len() as u32;
                for (a, b) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                    let corner = center + (normal + u * a + v * b) * half;
                    self.mesh.vertices.push(Vertex {
                        uv1: rig::pack([(self.segment as u16, 1.0)]),
                        ..vertex(corner, normal, color, 1.0)
                    });
                }
                self.mesh
                    .indices
                    .extend([0, 1, 2, 0, 2, 3].map(|index| first + index));
            }
        }
    }

    fn finish(self) -> ModelMesh {
        finish(self.mesh)
    }
}

/// Sphère de rayon 1.
fn ball(color: [f32; 3]) -> ModelMesh {
    const RINGS: u32 = 8;
    const SIDES: u32 = 14;
    let mut mesh = ModelMesh::default();
    for ring in 0..=RINGS {
        let (across, up) = (ring as f32 / RINGS as f32 * std::f32::consts::PI).sin_cos();
        for side in 0..=SIDES {
            let (sin, cos) = (side as f32 / SIDES as f32 * std::f32::consts::TAU).sin_cos();
            let place = Vec3::new(sin * across, up, cos * across);
            mesh.vertices.push(vertex(place, place, color, 1.0));
        }
    }
    for ring in 0..RINGS {
        for side in 0..SIDES {
            let a = ring * (SIDES + 1) + side;
            let (b, c, d) = (a + 1, a + SIDES + 1, a + SIDES + 2);
            // Aux pôles, un des deux triangles est vide.
            if ring > 0 {
                mesh.indices.extend([a, c, b]);
            }
            if ring + 1 < RINGS {
                mesh.indices.extend([b, c, d]);
            }
        }
    }
    finish(mesh)
}

/// Muret circulaire d'un mètre de rayon, qui s'efface vers le haut, et son sol
/// à peine teinté. Se voit des deux côtés.
fn rim(color: [f32; 3]) -> ModelMesh {
    const SIDES: u32 = 48;
    const HIGH: f32 = 0.35;
    let mut mesh = ModelMesh::default();
    let dim = |part: f32| color.map(|c| c * part);
    for side in 0..=SIDES {
        let (sin, cos) = (side as f32 / SIDES as f32 * std::f32::consts::TAU).sin_cos();
        let out = Vec3::new(sin, 0.0, cos);
        for (y, part) in [(0.0, 1.0), (HIGH, 0.0)] {
            mesh.vertices
                .push(vertex(out + Vec3::Y * y, out, dim(part), 1.0));
        }
        mesh.vertices
            .push(vertex(out + Vec3::Y * 0.02, Vec3::Y, dim(0.12), 1.0));
    }
    let center = mesh.vertices.len() as u32;
    let middle = vertex(Vec3::Y * 0.02, Vec3::Y, dim(0.12), 1.0);
    mesh.vertices.push(middle);
    for side in 0..SIDES {
        let (a, b) = (side * 3, side * 3 + 3);
        let wall = [a, b, a + 1, a + 1, b, b + 1];
        mesh.indices.extend(wall);
        mesh.indices.extend(wall.iter().rev());
        mesh.indices.extend([center, a + 2, b + 2]);
    }
    finish(mesh)
}

/// Disque à plat (face vers +Y), opaque au centre et fondu au bord.
fn disc(radius: f32, color: [f32; 3]) -> ModelMesh {
    const SIDES: u32 = 10;
    let mut mesh = ModelMesh::default();
    mesh.vertices.push(vertex(Vec3::ZERO, Vec3::Y, color, 1.0));
    for (ring, weight) in [(0.45, 0.9), (1.0, 0.0)] {
        for side in 0..SIDES {
            let (sin, cos) = (side as f32 / SIDES as f32 * std::f32::consts::TAU).sin_cos();
            let place = Vec3::new(sin, 0.0, cos) * radius * ring;
            mesh.vertices.push(vertex(place, Vec3::Y, color, weight));
        }
    }
    for side in 0..SIDES {
        let (a, b) = (1 + side, 1 + (side + 1) % SIDES);
        let (c, d) = (a + SIDES, b + SIDES);
        mesh.indices.extend([0, a, b, a, c, d, a, d, b]);
    }
    finish(mesh)
}

fn finish(mut mesh: ModelMesh) -> ModelMesh {
    let points = || mesh.vertices.iter().map(|v| Vec3::from(v.position));
    let low = points().fold(Vec3::INFINITY, Vec3::min);
    let high = points().fold(Vec3::NEG_INFINITY, Vec3::max);
    mesh.bounds = [low.into(), high.into()];
    mesh.parts = vec![MeshPart {
        first_index: 0,
        index_count: mesh.indices.len() as u32,
    }];
    mesh
}

/// Interface de jeu : réticule, munitions, touches et vie des cibles.
pub struct HudPlugin;

impl Plugin for HudPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, spawn_hud).add_systems(
            Update,
            (
                show_ammo,
                show_health,
                show_abilities,
                show_confirmation,
                show_bars.after(SimulationSet::Camera),
            ),
        );
    }
}

/// Barres de vie affichées au plus.
const BARS: usize = 8;
/// Largeur d'une barre de vie, en pixels de l'interface.
const BAR_WIDTH: f32 = 70.0;
/// Fond d'une capacité prête, en cours, en attente.
const READY: Color = Color::srgba(0.05, 0.08, 0.12, 0.65);
const ACTIVE: Color = Color::srgba(0.1, 0.4, 0.75, 0.8);
const WAITING: Color = Color::srgba(0.25, 0.08, 0.06, 0.65);
const WHITE: Color = Color::srgba(1.0, 1.0, 1.0, 0.9);
const HEAD_COLOR: Color = Color::srgb(1.0, 0.78, 0.2);
const KILL_COLOR: Color = Color::srgb(1.0, 0.25, 0.2);

/// Racine, montrée seulement avec une arme.
#[derive(Component)]
struct Hud;

#[derive(Component)]
struct AmmoText;

#[derive(Component)]
struct StatusText;

/// Vie du joueur : le nombre, et la barre.
#[derive(Component)]
struct HealthText;

#[derive(Component)]
struct HealthFill;

/// Bords de l'écran, rouges quand on est touché.
#[derive(Component)]
struct Wound;

/// Case d'une capacité, en bas de l'écran.
#[derive(Component, Clone, Copy, PartialEq)]
enum Cell {
    /// Maj : course ou première capacité.
    First,
    /// E.
    Second,
    /// Clic droit.
    Secondary,
    /// A.
    Ultimate,
}

/// Ce que la case dit de la capacité.
#[derive(Component)]
struct CellText(Cell);

/// Trait de la confirmation de touche.
#[derive(Component)]
struct ConfirmMark;

#[derive(Component)]
struct Bar(usize);

#[derive(Component)]
struct BarFill(usize);

fn spawn_hud(mut commands: Commands, fonts: Res<Fonts>) {
    let text = |size: f32, bold: bool| {
        let font = if bold { &fonts.bold } else { &fonts.regular };
        (
            Text::new(""),
            TextFont {
                font: font.into(),
                font_size: FontSize::Px(size),
                ..default()
            },
            TextColor(WHITE),
        )
    };
    // Trait centré sur le réticule, décalé et tourné.
    let stroke = |x: f32, y: f32, width: f32, height: f32, turn: f32| {
        (
            Node {
                position_type: PositionType::Absolute,
                left: percent(50),
                top: percent(50),
                width: px(width),
                height: px(height),
                margin: UiRect {
                    left: px(x - width * 0.5),
                    top: px(y - height * 0.5),
                    ..default()
                },
                ..default()
            },
            UiTransform::from_rotation(Rot2::radians(turn)),
        )
    };
    commands
        .spawn((
            Hud,
            Visibility::Hidden,
            Pickable::IGNORE,
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                ..default()
            },
        ))
        .with_children(|hud| {
            for (x, y, width, height) in [
                (0.0, 0.0, 3.0, 3.0),
                (-11.0, 0.0, 8.0, 2.0),
                (11.0, 0.0, 8.0, 2.0),
                (0.0, -11.0, 2.0, 8.0),
                (0.0, 11.0, 2.0, 8.0),
            ] {
                hud.spawn((stroke(x, y, width, height, 0.0), BackgroundColor(WHITE)));
            }
            for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                hud.spawn((
                    ConfirmMark,
                    Visibility::Hidden,
                    stroke(
                        x * 13.0,
                        y * 13.0,
                        13.0,
                        3.0,
                        x * y * std::f32::consts::FRAC_PI_4,
                    ),
                    BackgroundColor(WHITE),
                ));
            }
            hud.spawn((
                Wound,
                Pickable::IGNORE,
                Node {
                    position_type: PositionType::Absolute,
                    width: percent(100),
                    height: percent(100),
                    border: UiRect::all(px(14)),
                    ..default()
                },
                BorderColor::all(Color::NONE),
            ));
            hud.spawn(Node {
                position_type: PositionType::Absolute,
                left: px(56),
                bottom: px(44),
                flex_direction: FlexDirection::Column,
                row_gap: px(6),
                ..default()
            })
            .with_children(|corner| {
                corner.spawn((HealthText, text(40.0, true)));
                corner.spawn((
                    Node {
                        width: px(260),
                        height: px(14),
                        padding: UiRect::all(px(2)),
                        ..default()
                    },
                    BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.6)),
                    children![(
                        HealthFill,
                        Node {
                            width: percent(100),
                            height: percent(100),
                            ..default()
                        },
                        BackgroundColor(WHITE),
                    )],
                ));
            });
            hud.spawn(Node {
                position_type: PositionType::Absolute,
                right: px(56),
                bottom: px(44),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::End,
                ..default()
            })
            .with_children(|corner| {
                corner.spawn((StatusText, text(20.0, false)));
                corner.spawn((AmmoText, text(52.0, true)));
            });
            hud.spawn(Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                bottom: px(44),
                justify_content: JustifyContent::Center,
                column_gap: px(10),
                ..default()
            })
            .with_children(|row| {
                for (ability, key) in [
                    (Cell::First, "Maj"),
                    (Cell::Second, "E"),
                    (Cell::Secondary, "Clic droit"),
                    (Cell::Ultimate, "A"),
                ] {
                    row.spawn((
                        ability,
                        Node {
                            min_width: px(120),
                            padding: UiRect::axes(px(8), px(6)),
                            flex_direction: FlexDirection::Column,
                            align_items: AlignItems::Center,
                            ..default()
                        },
                        BackgroundColor(READY),
                    ))
                    .with_children(|cell| {
                        cell.spawn((CellText(ability), text(20.0, true)));
                        let mut key_text = text(14.0, false);
                        key_text.0 = Text::new(key);
                        cell.spawn(key_text);
                    });
                }
            });
            for index in 0..BARS {
                hud.spawn((
                    Bar(index),
                    Visibility::Hidden,
                    Node {
                        position_type: PositionType::Absolute,
                        width: px(BAR_WIDTH),
                        height: px(7),
                        padding: UiRect::all(px(1)),
                        ..default()
                    },
                    BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.6)),
                    children![(
                        BarFill(index),
                        Node {
                            width: percent(100),
                            height: percent(100),
                            ..default()
                        },
                        BackgroundColor(KILL_COLOR),
                    )],
                ));
            }
        });
}

fn show_ammo(
    game: Res<Game>,
    combat: Res<Combat>,
    mut hud: Query<&mut Visibility, With<Hud>>,
    mut ammo: Query<(&mut Text, &mut TextColor), With<AmmoText>>,
    mut status: Query<&mut Text, (With<StatusText>, Without<AmmoText>)>,
) {
    let (weapon, kit) = (game.local.weapon, &game.local.kit);
    for mut visibility in &mut hud {
        visibility.set_if_neq(if weapon.is_some() {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }
    let Some(weapon) = weapon else {
        return;
    };
    for (mut text, mut color) in &mut ammo {
        let shown = format!("{} / {}", weapon.ammo, kit.weapon.magazine);
        text.set_if_neq(Text(shown));
        let low = weapon.ammo <= kit.weapon.magazine / 5;
        color.set_if_neq(TextColor(if low { KILL_COLOR } else { WHITE }));
    }
    for mut text in &mut status {
        let shown = if weapon.reload > 0.0 {
            "Rechargement…".to_owned()
        } else if combat.downed > 0 {
            format!("Robots abattus : {}", combat.downed)
        } else {
            kit.weapon.name.to_owned()
        };
        text.set_if_neq(Text(shown));
    }
}

/// Vie restante, et rouge aux bords de l'écran quand un tir touche.
fn show_health(
    game: Res<Game>,
    (combat, time): (Res<Combat>, Res<Time<Real>>),
    mut texts: Query<&mut Text, With<HealthText>>,
    mut fills: Query<(&mut Node, &mut BackgroundColor), With<HealthFill>>,
    mut edges: Query<&mut BorderColor, With<Wound>>,
) {
    let (kit, abilities) = (&game.local.kit, &game.local.abilities);
    let health = abilities.health(kit);
    for mut text in &mut texts {
        text.set_if_neq(Text(if abilities.alive(kit) {
            format!("{} / {}", health.ceil(), kit.health)
        } else {
            "À terre…".to_owned()
        }));
    }
    let part = health / kit.health;
    for (mut node, mut color) in &mut fills {
        let width = percent(100.0 * part);
        if node.width != width {
            node.width = width;
        }
        color.set_if_neq(BackgroundColor(if part < 0.35 {
            KILL_COLOR
        } else {
            WHITE
        }));
    }
    let since = (time.elapsed_secs_f64() - combat.struck) / WOUND;
    let strength = if abilities.alive(kit) {
        0.6 * (1.0 - since.clamp(0.0, 1.0)) as f32
    } else {
        0.7
    };
    for mut edge in &mut edges {
        edge.set_if_neq(BorderColor::all(Color::srgba(0.8, 0.05, 0.02, strength)));
    }
}

/// Nom et fond d'une case ; `None` : le héros n'a rien sur cette touche.
fn cell(player: &LocalPlayer, cell: Cell) -> Option<(String, Color)> {
    let kit = &player.kit;
    let waiting = |wait: f32| format!("{} s", wait.ceil());
    let index = match cell {
        Cell::First if kit.sprint.is_some() => {
            let shown = if player.sprinting { ACTIVE } else { READY };
            return Some(("Course".to_owned(), shown));
        }
        Cell::First => 0,
        Cell::Second => 1,
        Cell::Ultimate => {
            let ultimate = kit.ultimate.as_ref()?;
            let left = player.abilities.state.visor;
            if left > 0.0 {
                let shown = format!("{} : {left:.0} s", ultimate.name, left = left.ceil());
                return Some((shown, ACTIVE));
            }
            let part = player.abilities.state.charge / ultimate.cost;
            return Some(if part >= 1.0 {
                (ultimate.name.to_string(), ACTIVE)
            } else {
                let percent = (part * 100.0).floor();
                (format!("{} : {percent} %", ultimate.name), WAITING)
            });
        }
        Cell::Secondary => {
            let rockets = kit.rockets.as_ref()?;
            let wait = player.weapon.map_or(0.0, |weapon| weapon.rockets);
            return Some(if wait > 0.0 {
                (waiting(wait), WAITING)
            } else {
                (rockets.name.to_string(), READY)
            });
        }
    };
    let ability = kit.abilities[index].as_ref()?;
    let slot = player.abilities.state.slots[index];
    if matches!(ability.effect, Effect::Rewind { .. }) && player.abilities.rewinding() {
        return Some((ability.name.to_string(), ACTIVE));
    }
    Some(if slot.charges == 0 {
        (waiting(slot.recharge), WAITING)
    } else if ability.charges > 1 {
        (format!("{} × {}", ability.name, slot.charges), READY)
    } else {
        (ability.name.to_string(), READY)
    })
}

fn show_abilities(
    game: Res<Game>,
    mut cells: Query<(&Cell, &mut Node, &mut BackgroundColor)>,
    mut texts: Query<(&CellText, &mut Text)>,
) {
    for (which, mut node, mut color) in &mut cells {
        let shown = cell(&game.local, *which);
        let display = if shown.is_some() {
            Display::Flex
        } else {
            Display::None
        };
        if node.display != display {
            node.display = display;
        }
        if let Some((_, shown)) = shown {
            color.set_if_neq(BackgroundColor(shown));
        }
    }
    for (CellText(which), mut text) in &mut texts {
        if let Some((shown, _)) = cell(&game.local, *which) {
            text.set_if_neq(Text(shown));
        }
    }
}

fn show_confirmation(
    combat: Res<Combat>,
    time: Res<Time<Real>>,
    mut marks: Query<(&mut Visibility, &mut BackgroundColor), With<ConfirmMark>>,
) {
    let now = time.elapsed_secs_f64();
    let shown = combat.confirmed.filter(|c| {
        // Une cible abattue se voit plus longtemps.
        now - c.at < if c.killed { CONFIRM * 2.5 } else { CONFIRM }
    });
    for (mut visibility, mut color) in &mut marks {
        visibility.set_if_neq(if shown.is_some() {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
        if let Some(hit) = shown {
            color.set_if_neq(BackgroundColor(match (hit.killed, hit.head) {
                (true, _) => KILL_COLOR,
                (_, true) => HEAD_COLOR,
                _ => WHITE,
            }));
        }
    }
}

/// Vie des cibles blessées, au-dessus de leur tête, si rien ne les cache.
fn show_bars(
    game: Res<Game>,
    camera: Res<ModelCamera>,
    time: Res<Time<Real>>,
    scale: Res<UiScale>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
    mut bars: Query<(&Bar, &mut Node, &mut Visibility), Without<BarFill>>,
    mut fills: Query<(&BarFill, &mut Node), Without<Bar>>,
) {
    let Ok(window) = windows.single() else {
        return;
    };
    let size = window.size() / scale.0;
    let projection = camera.view_projection(window.width() / window.height().max(1.0));
    let wounded: Vec<(Vec2, f32)> = game
        .remotes_at(time.elapsed_secs_f64())
        .filter_map(|(remote, shown)| {
            let (health, max) = remote.health.filter(|(h, max)| *h > 0 && h < max)?;
            let top = Vec3::from(shown.position) + Vec3::Y * 2.05;
            let place = projection * top.extend(1.0);
            if place.w <= 0.1 {
                return None;
            }
            let toward = top - camera.eye;
            let hidden = game.local.world.as_ref().is_some_and(|world| {
                world.blocked(camera.eye.into(), toward.into(), toward.length())
            });
            let at = Vec2::new(place.x, -place.y) / place.w * 0.5 + 0.5;
            (!hidden).then_some((at * size, f32::from(health) / f32::from(max)))
        })
        .take(BARS)
        .collect();
    for (Bar(index), mut node, mut visibility) in &mut bars {
        let Some((at, _)) = wounded.get(*index) else {
            visibility.set_if_neq(Visibility::Hidden);
            continue;
        };
        visibility.set_if_neq(Visibility::Inherited);
        (node.left, node.top) = (px(at.x - BAR_WIDTH * 0.5), px(at.y));
    }
    for (BarFill(index), mut node) in &mut fills {
        if let Some((_, part)) = wounded.get(*index) {
            node.width = percent(part * 100.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// La dernière capacité se retient, puis s'oublie ; seul un retour dure.
    #[test]
    fn the_last_ability_is_remembered_for_a_while() {
        let kit = promethee_sim::heroes::TRACER;
        let path = [Vec3::ZERO, Vec3::Z * 7.0];
        let mut combat = Combat::default();
        combat.used(&kit, 128, Vec3::Z, path, 5.0);
        assert!(combat.cast(5.5).is_some_and(|cast| cast.slot == 1));
        assert_eq!(combat.lasting, Some(1));
        combat.used(&kit, 16, Vec3::ZERO, path, 9.0);
        let cast = combat.cast(9.1).unwrap();
        assert_eq!((cast.slot, cast.toward, cast.length), (0, Vec3::Z, None));
        assert_eq!(combat.lasting, None);
        assert!(combat.cast(20.0).is_none());
    }

    /// En rafale, chaque recul se fond dans le suivant ; il retombe ensuite.
    #[test]
    fn rapid_fire_blends_one_recoil_into_the_next() {
        let mut combat = Combat::default();
        let mut kicks = Vec::new();
        for frame in 0..120 {
            let now = f64::from(frame) / 240.0;
            if frame % 12 == 0 && frame < 72 {
                combat.note(None, false, now);
            }
            kicks.push(combat.kick(now));
        }
        assert_eq!(kicks[0], 0.0);
        assert!(
            kicks
                .windows(2)
                .all(|pair| (pair[1] - pair[0]).abs() < 0.13)
        );
        assert!(kicks[36..72].iter().all(|kick| (0.5..0.95).contains(kick)));
        assert!(kicks[119] < 0.01, "{}", kicks[119]);
        assert_eq!(combat.shot(None, 0.26).unwrap().ages[5], 0.26);
    }

    /// Hors ligne : le joueur tire sur ce qu'il voit, la touche est jugée,
    /// comptée, et la cible tombe.
    #[test]
    fn offline_shots_down_a_bot() {
        let mut offline = Offline::new(3);
        let mut game = GameWorld::default();
        let mut combat = Combat::default();
        game.local.weapon = Some(offline.enter(&game.local.kit, None));
        let dt = 0.016;
        let mut events = Vec::new();
        for step in 0..150 {
            let now = f64::from(step) * f64::from(dt);
            for event in events.drain(..) {
                if let Some(client_game::Change::Shot(shot)) = game.apply(event, now) {
                    combat.judged(&shot, &game, now);
                }
            }
            // Le premier robot est droit devant : viser le corps.
            let input = client_game::PlayerInput {
                fire: step > 10,
                pitch: (-0.7f32 / 7.0).atan(),
                seen: game.seen_at(now),
                ..default()
            };
            let done = game.local.predict(&input, dt);
            let state = game.local.predicted;
            if done.fired.bullet {
                combat.fired(&state, &game, now);
            }
            offline.step(
                (&game.local.kit, &game.local.abilities, &state, &done),
                dt,
                None,
                &mut events,
            );
            if combat.downed > 0 {
                break;
            }
        }
        assert_eq!(combat.downed, 1);
        assert!(combat.confirmed.unwrap().killed);
        assert!(combat.marks.is_empty(), "toutes les balles ont touché");
        assert_eq!(game.local.weapon.unwrap().ammo, 20);
        let fell: Vec<_> = game.remotes.values().filter(|r| r.fell.is_some()).collect();
        assert_eq!(fell.len(), 1);
    }

    /// La roquette part à l'écran, explose une fois jugée, et blesse.
    #[test]
    fn an_offline_rocket_flies_then_explodes() {
        let mut offline = Offline::new(1);
        let mut game = GameWorld::default();
        game.local.kit = Arc::new(SOLDIER_76);
        game.local.weapon = Some(offline.enter(&game.local.kit, None));
        let mut combat = Combat::default();
        let (dt, mut events, mut seen) = (0.016, Vec::new(), 0);
        for step in 0..60 {
            let now = f64::from(step) * f64::from(dt);
            for event in events.drain(..) {
                if let Some(client_game::Change::Shot(shot)) = game.apply(event, now) {
                    combat.judged(&shot, &game, now);
                }
            }
            seen += usize::from(!combat.rockets.is_empty());
            let input = client_game::PlayerInput {
                rockets: true,
                pitch: (-0.7f32 / 7.0).atan(),
                ..default()
            };
            let done = game.local.predict(&input, dt);
            let state = game.local.predicted;
            if done.fired.rocket {
                let rockets = game.local.kit.rockets.as_ref().unwrap();
                combat.launched(&state, rockets, &game, now);
            }
            offline.step(
                (&game.local.kit, &game.local.abilities, &state, &done),
                dt,
                None,
                &mut events,
            );
        }
        assert!((5..20).contains(&seen), "{seen} pas de vol");
        assert!(combat.rockets.is_empty() && combat.confirmed.is_some());
        let health = game.remotes.values().next().unwrap().health;
        assert_eq!(health, Some((BOT_HEALTH - 110, BOT_HEALTH)));
    }

    /// La bombe part à l'écran, colle au robot, explose, et le tue ; ses dégâts
    /// ne rechargent pas l'ultime.
    #[test]
    fn an_offline_bomb_sticks_then_bursts() {
        let mut offline = Offline::new(1);
        let mut game = GameWorld::default();
        game.local.kit = Arc::new(heroes::TRACER);
        game.local.weapon = Some(offline.enter(&game.local.kit, None));
        game.local.abilities.earn(&heroes::TRACER, 1e6);
        let mut combat = Combat::default();
        let (dt, mut events, mut stuck, mut burst) = (0.016, Vec::new(), 0, false);
        for step in 0..150 {
            let now = f64::from(step) * f64::from(dt);
            for event in events.drain(..) {
                if let Some(client_game::Change::Shot(shot)) = game.apply(event, now) {
                    combat.judged(&shot, &game, now);
                }
            }
            combat.carry(&game, now);
            stuck += usize::from(combat.bombs.iter().any(|bomb| bomb.stuck.is_some()));
            burst |= combat.blasts.iter().any(|blast| blast.bomb);
            let input = client_game::PlayerInput {
                ultimate: true,
                ..default()
            };
            let done = game.local.predict(&input, dt);
            let state = game.local.predicted;
            if done.fired.ultimate {
                let ultimate = game.local.kit.ultimate.as_ref().unwrap();
                let bomb = ultimate.effect.bomb().unwrap();
                combat.thrown(&state, bomb, &game, now);
            }
            let step = (&*game.local.kit, &game.local.abilities, &state, &done);
            assert_eq!(offline.step(step, dt, None, &mut events).earned, 0.0);
        }
        assert!((55..70).contains(&stuck), "{stuck} pas collée");
        assert!(burst && combat.bombs.is_empty() && combat.downed == 1);
    }

    #[test]
    fn shapes_face_outwards() {
        let mut shape = Shape::default();
        shape.block(Vec3::splat(-1.0), Vec3::splat(1.0), [1.0; 3]);
        for mesh in [shape.finish(), disc(1.0, [0.0; 3]), ball([1.0; 3])] {
            for face in mesh.indices.as_chunks::<3>().0 {
                let [a, b, c] = face.map(|i| mesh.vertices[i as usize]);
                let point = |v: &Vertex| Vec3::from(v.position);
                let side = (point(&b) - point(&a)).cross(point(&c) - point(&a));
                assert!(side.dot(a.normal.into()) > 0.0);
            }
        }
    }

    /// L'arme est à droite et sous le regard, canon vers l'avant.
    #[test]
    fn the_muzzle_is_on_the_right() {
        // Regard vers +Z : la droite est -X.
        let ahead = muzzle(Vec3::ZERO, Vec3::Z);
        assert!(ahead.x < 0.0 && ahead.y < 0.0 && ahead.z > 0.5, "{ahead}");
        let up = muzzle(Vec3::ZERO, Vec3::new(0.0, 0.7, 0.7).normalize());
        assert!(up.y > 0.2, "{up}");
    }
}
