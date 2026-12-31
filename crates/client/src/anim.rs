// SPDX-License-Identifier: MIT
//! Mouvements des personnages.
//!
//! Un héros importé avec ses animations les joue ([`Animator::play`]) :
//! arrêt, course dans huit directions, sprint et saut, mêlés selon la vitesse.
//! Sinon, tout est calculé, sans aucun fichier : une pose place les pieds et les
//! mains, et chaque membre s'y plie ; le même code anime tout humanoïde dont
//! `client_assets::rig` a reconnu le squelette.
//!
//! Les pieds au sol reculent exactement à la vitesse de déplacement : ils ne
//! glissent pas, quelle que soit l'allure ou la direction.

use std::f32::consts::{PI, TAU};
use std::sync::Arc;

use bevy::prelude::*;
use client_assets::rig::{ARM, HEAD, LEG, PELVIS, Rig, SEGMENTS, TORSO};
use client_assets::skeleton::{self, Armature, Clip, Local};
use client_render::Pose;
use promethee_sim::{CROUCH_SPEED, MOVE_SPEED};

/// Taille pour laquelle les distances de ce fichier sont écrites, en mètres
/// (longueur de jambe) : elles suivent celle du personnage.
const LEG_LENGTH: f32 = 0.9;
/// Passage de l'envol à la pose de chute, en secondes.
const LANDING: f32 = 0.1;
/// Vitesse de chute d'une réception entière, en m/s.
const FULL_LANDING: f32 = 5.0;
/// Au-delà, un déplacement est une téléportation, en m/s.
const JUMP_CUT: f32 = 40.0;
/// Temps pendant lequel un bond se voit dans la position affichée, en secondes
/// (deux pas de simulation et un peu plus).
const DASH: f32 = 0.04;

/// Ce que fait un personnage à cette image.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Motion {
    pub position: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    /// En l'air ; `None` : à deviner d'après la vitesse verticale.
    pub airborne: Option<bool>,
    /// Accroupi, de 0 à 1.
    pub crouch: f32,
    /// Vitesse au sol du héros, en m/s ; 0 : celle de base.
    pub pace: f32,
    pub sprinting: bool,
    /// Tient une arme à deux mains.
    pub armed: bool,
    /// Recul de l'arme, de 0 à 1.
    pub kick: f32,
    /// Avancée du rechargement, de 0 à 1.
    pub reload: Option<f32>,
    /// Dernier tir, s'il est récent.
    pub shot: Option<Firing>,
    /// Dernière capacité, si elle est récente.
    pub cast: Option<Cast>,
}

/// Capacité en cours ou juste finie.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cast {
    /// Sa place : 0 (Maj), 1 (E) ou 2 (ultime).
    pub slot: usize,
    /// Secondes depuis son départ.
    pub age: f32,
    /// Direction du bond, dans le repère du personnage (+X : gauche).
    pub toward: Vec3,
    /// Durée imposée à son animation, en secondes ; `None` : la sienne.
    pub length: Option<f32>,
    /// Part du bond vraiment faite, de 0 (contre un mur) à 1 ; 1 sans bond.
    pub reach: f32,
}

/// Arrivée et départ d'une animation de capacité, en secondes.
const CAST: f32 = 0.05;

impl Cast {
    fn name(&self) -> &'static str {
        ["ability1", "ability2", "ultimate"][self.slot.min(2)]
    }

    /// Animation prise telle quelle : son avancée (0 à 1) et son poids.
    pub fn whole<'a>(&self, full: &'a Armature) -> Option<(&'a Clip, f32, f32)> {
        let clip = full.clips.get(self.name())?;
        let length = self.length.unwrap_or(clip.duration());
        // La suite, quand il y en a une, reprend la pose où elle est.
        let chained = full.clips.contains_key(&format!("{}_end", self.name()));
        let left = if chained { CAST } else { length - self.age };
        let weight = smooth(self.age.min(left) / CAST);
        (self.age < length).then_some((clip, self.age / length, weight))
    }

    /// Arrêté par un mur, un bond se voit à ses effets seulement : son animation
    /// jette le corps en avant pendant une seconde, comme s'il courait encore.
    fn fits(&self) -> bool {
        self.reach > 0.95
    }

    /// Superpose ses animations relatives : par direction, ou à sa fin.
    pub fn over(&self, full: &Armature, pose: &mut [Local]) {
        let name = self.name();
        let mut shares = Vec::new();
        let mut add = |name: String, age: f32, weight: f32| {
            if let Some(clip) = full.clips.get(&name)
                && (0.0..clip.duration()).contains(&age)
            {
                shares.push((clip, age / clip.duration(), weight));
            }
        };
        let way = |way: &usize| full.clips.contains_key(&format!("{name}_{way}"));
        let ways: Vec<usize> = (0..8).filter(way).collect();
        if !ways.is_empty() {
            for (way, part) in between(&ways, self.toward) {
                add(format!("{name}_{way}"), self.age, part);
            }
        }
        add(format!("{name}_over"), self.age, 1.0);
        let end = self
            .length
            .or_else(|| Some(full.clips.get(name)?.duration()));
        if let Some(end) = end {
            add(format!("{name}_end"), self.age - end, 1.0);
        }
        superpose(full, pose, shares);
    }
}

impl Landed {
    /// Superpose la réception de sa direction, ou celle sur place.
    fn over(&self, full: &Armature, pose: &mut [Local], now: f64) {
        let age = (now - self.at) as f32;
        let mut shares = Vec::new();
        for (kind, share) in [("", 1.0 - self.run), ("sprint_", self.run)] {
            let known = |name: &str| full.clips.contains_key(&format!("{kind}{name}"));
            let ways: Vec<usize> = (0..8).filter(|way| known(&format!("land_{way}"))).collect();
            let gone = match (ways.is_empty(), known("land")) {
                (true, _) => 0.0,
                (false, false) => 1.0,
                (false, true) => smooth(self.toward.length() / 2.5),
            };
            let ways = between(&ways, self.toward);
            let ways = ways.map(|(way, part)| (format!("_{way}"), part * gone));
            for (way, part) in ways.into_iter().chain([(String::new(), 1.0 - gone)]) {
                let clip = full.clips.get(&format!("{kind}land{way}"));
                let Some(clip) = clip.filter(|clip| age < clip.duration()) else {
                    continue;
                };
                let weight = share * part * self.force;
                if weight > 1e-3 {
                    shares.push((clip, age / clip.duration(), weight));
                }
            }
        }
        superpose(full, pose, shares);
    }
}

/// Tirs retenus pour le recul.
pub const RECENT: usize = 6;
/// Fondu d'une animation de tir dans la suivante, en secondes. Mesuré à
/// l'image sur le jeu : les pistolets de Tracer, dont l'animation part d'un
/// coup, mettent une à deux images de vidéo (1/30 s) à reculer.
const FADE: f32 = 0.035;
/// Pas de l'animation de tir, en secondes : deux par image du jeu.
const STEP: f32 = 1.0 / 60.0;

/// Tirs récents : balles ou roquettes, et le temps passé depuis chacun, le plus
/// récent d'abord, en secondes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Firing {
    pub rocket: bool,
    pub ages: [f32; RECENT],
}

impl Firing {
    /// Mouvement superposé aux autres animations.
    fn clip(self) -> &'static str {
        if self.rocket { "rocket" } else { "fire" }
    }

    /// Moments d'une animation de cette durée à mêler (avancée de 0 à 1, poids).
    /// Chaque tir la relance, et le fondu en garde une moyenne sur [`FADE`]. Ce
    /// qui manque pour faire 1 est du repos.
    pub fn shares(&self, length: f32) -> Vec<(f32, f32)> {
        let mut shares = Vec::new();
        // Jusqu'au tir suivant, déjà plus récent.
        let mut next = 0.0;
        for age in self.ages {
            let end = (age - next).min(length);
            next = age;
            let gone = |since: f32| ((since - age) / FADE).exp();
            // Trop ancien pour compter encore.
            if !age.is_finite() || gone(end) < 1e-3 {
                break;
            }
            let mut from = 0.0;
            while from < end {
                let to = (from + STEP).min(end);
                shares.push(((from + to) * 0.5 / length, gone(to) - gone(from)));
                from = to;
            }
        }
        shares
    }
}

/// Sans rien de neuf, la pose est refaite à cet intervalle, en secondes (elle
/// finit de se stabiliser).
const REFRESH: f64 = 1.0 / 30.0;

/// Allure d'un personnage, suivie d'une image à l'autre.
#[derive(Clone, Debug, Default)]
pub struct Animator {
    last: Option<(Vec3, f64)>,
    /// Vitesse lissée dans le repère du personnage (x : gauche, z : avant).
    velocity: Vec3,
    /// Allure au sol, qui ne retombe pas à zéro quand on fait demi-tour, et part
    /// de chaque direction (tous les 45°).
    speed: f32,
    ways: [f32; 8],
    /// Avancée du cycle de marche, de 0 à 1.
    phase: f32,
    /// Passage en l'air et à la course, de 0 à 1.
    air: f32,
    run: f32,
    /// Vitesse au moment de quitter le sol : elle donne le saut joué jusqu'à la
    /// réception.
    launch: Vec3,
    /// Début du saut en cours.
    leap: Option<f64>,
    /// Vitesse verticale précédente, et saut repris sans toucher le sol.
    climb: f32,
    bounce: bool,
    /// En l'air à l'image précédente, et dernière réception.
    flying: bool,
    landed: Option<Landed>,
    /// Dernière pose, et ce dont elle vient.
    shown: Option<(Motion, Posed)>,
    /// De même pour un corps qui n'est pas celui d'un humain, et son instant.
    held: Option<(u64, Arc<Pose>)>,
}

/// Une réception : quand, dans quelle direction, en sprint ou non, et avec
/// quelle force (0 à 1).
#[derive(Clone, Copy, Debug)]
struct Landed {
    at: f64,
    toward: Vec3,
    run: f32,
    force: f32,
}

/// Une pose, et la place de l'arme (repère du personnage) s'il en tient une.
#[derive(Clone, Debug)]
pub struct Posed {
    pub pose: Arc<Pose>,
    pub weapon: Option<Mat4>,
    /// Place d'une seconde arme, dans la main gauche.
    pub left: Option<Mat4>,
}

impl Animator {
    /// Avance jusqu'à `now` et calcule la pose. Les autres personnages ne
    /// bougent pas à chaque image quand elles sont rapides : leur pose, et
    /// donc leur ombre, ne sont alors pas refaites.
    pub fn update(&mut self, rig: &Rig, motion: &Motion, now: f64) -> Posed {
        if let (Some((from, posed)), Some((_, at))) = (&self.shown, self.last)
            && from == motion
            && now - at < REFRESH
        {
            return posed.clone();
        }
        let posed = self.advance(rig, motion, now);
        self.shown = Some((*motion, posed.clone()));
        posed
    }

    /// Pose d'un corps qui n'est pas celui d'un humain (robot flottant) : il ne
    /// fait que se balancer. `shift` sépare les robots, qui sinon bougeraient,
    /// et seraient recalculés, tous à la fois.
    pub fn sway(&mut self, full: &Armature, shift: u32, now: f64) -> Option<Arc<Pose>> {
        let clip = ["sway", "idle"].iter().find_map(|n| full.clips.get(*n))?;
        let now = now + f64::from(shift % 64) * 0.618;
        let step = (now / REFRESH) as u64;
        if let Some((at, pose)) = &self.held
            && *at == step
        {
            return Some(pose.clone());
        }
        let part = (now / f64::from(clip.duration())).fract() as f32;
        let pose = blend(full, &[(clip, part, 1.0)]);
        let pose: Arc<Pose> = full.moves(&full.globals(&pose)).into();
        self.held = Some((step, pose.clone()));
        Some(pose)
    }

    fn advance(&mut self, rig: &Rig, motion: &Motion, now: f64) -> Posed {
        let size = rig.leg_length() / LEG_LENGTH;
        let (from, at) = self
            .last
            .replace((motion.position, now))
            .unwrap_or((motion.position, now));
        let dt = (now - at).clamp(0.0, 0.25) as f32;
        if dt > 0.0 {
            let moved = (motion.position - from) / dt;
            let local = Quat::from_rotation_y(-motion.yaw) * moved;
            // Un bond n'est pas une course, même arrêté court par un mur.
            let dashing = motion
                .cast
                .is_some_and(|cast| cast.length.is_none() && cast.age < DASH);
            let local = if dashing || local.length() > JUMP_CUT {
                self.velocity.with_y(0.0)
            } else {
                local
            };
            let ease = |rate: f32| 1.0 - (-rate * dt).exp();
            self.velocity += (local - self.velocity) * ease(12.0);
            let level = local.with_y(0.0);
            self.speed += (level.length() - self.speed) * ease(12.0);
            // D'une direction à l'autre, les jambes passent par des poses
            // mêlées ; plus lentement accroupi, où le bassin tourne beaucoup.
            if level.length() > 0.3 {
                let fresh = self.ways.iter().sum::<f32>() < 0.5;
                let turn = if fresh {
                    1.0
                } else {
                    ease(12.0 - 5.0 * motion.crouch)
                };
                let mut aim = [0.0; 8];
                for (way, part) in toward(level) {
                    aim[way] += part;
                }
                for (part, aim) in self.ways.iter_mut().zip(aim) {
                    *part += (aim - *part) * turn;
                }
            }
            if self.speed < 0.02 {
                self.speed = 0.0;
            }
            let airborne = motion.airborne.unwrap_or(self.velocity.y.abs() > 2.5);
            // Tomber d'un rebord n'est pas sauter ; repartir vers le haut, si.
            if local.y > 2.0 && (self.leap.is_none() || self.climb < 0.0) {
                self.bounce = self.air > 0.5;
                self.leap = Some(now);
            }
            self.leap = self.leap.filter(|_| airborne);
            if self.flying && !airborne {
                self.landed = Some(Landed {
                    at: now,
                    toward: self.velocity.with_y(0.0),
                    run: self.run,
                    force: smooth(-self.climb / FULL_LANDING),
                });
            }
            self.flying = airborne;
            self.climb = local.y;
            // L'impulsion est brève : un saut quitte le sol d'un coup.
            let rate = if self.leap.is_some() { 30.0 } else { 12.0 };
            self.air += (f32::from(u8::from(airborne)) - self.air) * ease(rate);
            // Sans appui, le corps ne se retourne pas d'un coup quand le joueur
            // change de direction ; sauf les bras, pour tirer.
            let free = airborne && motion.shot.is_none();
            let run = ease(if free { 2.0 } else { 10.0 });
            self.run += (f32::from(u8::from(motion.sprinting)) - self.run) * run;
            if !airborne {
                self.launch += (self.velocity - self.launch) * ease(12.0);
            }
            // À l'arrêt, une pose exactement fixe : rien à renvoyer au GPU.
            if self.velocity.length() < 0.02 {
                self.velocity = Vec3::ZERO;
            }
            for part in [&mut self.air, &mut self.run] {
                if *part < 1e-3 {
                    *part = 0.0;
                }
            }
            let flat = self.velocity.with_y(0.0) / size;
            let cycle = match &rig.skeleton {
                Some(full) => self.cycle(full, motion),
                None => stride(flat.length(), flat.normalize_or(Vec3::Z)) * size,
            };
            // En l'air, les jambes ne courent plus.
            let length = if rig.skeleton.is_some() {
                self.speed
            } else {
                flat.length() * size
            };
            let step = length * dt / cycle * (1.0 - self.air);
            self.phase = (self.phase + step).fract();
        }
        match &rig.skeleton {
            Some(full) => self.play(full, motion, now),
            None => self.pose(rig, motion, size),
        }
    }

    /// Distance parcourue pendant un cycle des animations de course, en
    /// mètres : elles sont faites pour la vitesse de base et celle du sprint.
    fn cycle(&self, full: &skeleton::Skeleton, motion: &Motion) -> f32 {
        let pace = if motion.pace > 0.0 {
            motion.pace
        } else {
            MOVE_SPEED
        };
        let length = |name, speed: f32| {
            let clip = full.clips.get(name);
            clip.map_or(speed * 0.6, |clip| clip.duration() * speed)
        };
        let run = length("run_0", pace);
        let upright = run + (length("sprint_0", pace * SPRINT) - run) * self.run;
        upright + (length("crouch_0", CROUCH_SPEED) - upright) * motion.crouch
    }

    /// Pose tirée des animations du héros.
    fn play(&self, full: &skeleton::Skeleton, motion: &Motion, now: f64) -> Posed {
        let moving = smooth(self.speed / 2.5);
        let ground = 1.0 - self.air;
        let mut shares = Vec::with_capacity(6);
        let mut add = |name: &str, part: f32, weight: f32| {
            if weight > 1e-3
                && let Some(clip) = full.clips.get(name)
            {
                shares.push((clip, part, weight));
            }
        };
        let still = |name: &str| {
            let length = full.clips.get(name).map_or(1.0, |clip| clip.duration());
            (now / f64::from(length)).fract() as f32
        };
        // Accroupi, si le héros a les animations pour ça.
        let low = if full.clips.contains_key("crouch_idle") {
            motion.crouch
        } else {
            0.0
        };
        let stand = ground * (1.0 - low);
        add("idle", still("idle"), stand * (1.0 - moving));
        add(
            "crouch_idle",
            still("crouch_idle"),
            ground * low * (1.0 - moving),
        );
        // En l'air : le saut de la direction de départ, envol puis chute.
        // Changer de direction n'y touche pas : le corps n'a plus d'appui.
        let known = |name: &str| full.clips.contains_key(name);
        let launch = self.launch.with_y(0.0);
        for (kind, share) in [("", 1.0 - self.run), ("sprint_", self.run)] {
            let own = known(&format!("{kind}jump_0"));
            let kind = if own { kind } else { "" };
            let ways: Vec<usize> = (0..8)
                .filter(|way| known(&format!("{kind}jump_{way}")))
                .collect();
            // Il n'y a pas de saut sur place en sprint.
            let gone = if ways.is_empty() {
                0.0
            } else if !known(&format!("{kind}jump")) {
                1.0
            } else {
                smooth(launch.length() / 2.5)
            };
            let ways = between(&ways, launch);
            let ways = ways.map(|(way, part)| (format!("_{way}"), part * gone));
            for (way, part) in ways.into_iter().chain([(String::new(), 1.0 - gone)]) {
                let weight = self.air * share * part;
                // Impulsion, si on l'a, puis envol.
                let push = format!("{kind}leap{way}");
                let pushing = full.clips.get(&push).map_or(0.0, |clip| clip.duration());
                let name = format!("{kind}jump{way}");
                let leap = self.leap.zip(full.clips.get(&name));
                let (since, length) = leap.map_or((1.0, 0.0), |(start, clip)| {
                    ((now - start) as f32, clip.duration())
                });
                // Rebond : la pose de chute rejoint l'envol sans à-coup.
                let join = if self.bounce { since / LANDING } else { 1.0 };
                let left = pushing + length - since;
                let rising = smooth(left / LANDING) * smooth(join);
                if since < pushing {
                    add(&push, since / pushing, weight * rising);
                } else {
                    let part = (since - pushing) / length.max(1e-3);
                    add(&name, part.min(1.0), weight * rising);
                }
                add(&format!("{kind}fall{way}"), 0.0, weight * (1.0 - rising));
            }
        }
        for (direction, weight) in self.ways.into_iter().enumerate() {
            let weight = weight * moving * ground;
            // Le sprint n'existe que vers l'avant.
            let sprint = if matches!(direction, 0 | 1 | 7) {
                self.run
            } else {
                0.0
            };
            add(CROUCHED[direction], self.phase, weight * low);
            let weight = weight * (1.0 - low);
            add(RUNS[direction], self.phase, weight * (1.0 - sprint));
            add(SPRINTS[direction], self.phase, weight * sprint);
        }
        let mut pose = blend(full, &shares);
        if let Some(part) = motion.reload {
            reload(full, &mut pose, part);
        }
        if let Some(landed) = &self.landed {
            landed.over(full, &mut pose, now);
        }
        if let Some(cast) = motion.cast.filter(Cast::fits) {
            if let Some((clip, part, weight)) = cast.whole(full) {
                let action = blend(full, &[(clip, part, 1.0)]);
                // Il cède à la course, pour ne pas glisser (notre choix).
                let weight = weight * (1.0 - moving * smooth(cast.age / 0.3));
                // Tout le corps à l'arrêt ; en course, les jambes continuent.
                let legs = weight * (1.0 - moving) * ground * (1.0 - low);
                overlay(full, &mut pose, &action, weight);
                for (local, action) in pose.iter_mut().zip(&action) {
                    local.turn = local.turn.slerp(action.turn, legs);
                    local.place = local.place.lerp(action.place, legs);
                }
            }
            cast.over(full, &mut pose);
        }
        let recoil = recoil(full, &mut pose, motion.shot);
        let kick = if recoil { 0.0 } else { motion.kick };
        let mut globals = full.globals(&pose);

        // Visée : le buste, puis le haut du buste, se penchent comme le regard.
        let pitch = motion.pitch * (1.0 - self.run);
        for ((bone, carried), part) in [(&full.torso, 0.4), (&full.chest, 0.6)] {
            let kick = 0.04 * kick * part;
            let center = globals[*bone].w_axis.truncate();
            let bend = Mat4::from_translation(center)
                * Mat4::from_rotation_x(-pitch * part - kick)
                * Mat4::from_translation(-center);
            for (global, carried) in globals.iter_mut().zip(carried) {
                if *carried {
                    *global = bend * *global;
                }
            }
        }
        let held = || full.point(&globals, WEAPON_POINT);
        let between_hands = || {
            let [left, right] = full.hands.map(|[elbow, wrist]| {
                let [elbow, wrist] = [elbow, wrist].map(|bone| globals[bone].w_axis.truncate());
                wrist + (wrist - elbow).normalize_or_zero() * PALM
            });
            // En joue, dans l'axe du regard ; en course, d'une main à l'autre.
            let aim = Quat::from_rotation_x(-motion.pitch);
            let turn = aim.slerp(turn_between(Vec3::Z, left - right), self.run);
            Mat4::from_rotation_translation(turn, right - turn * GRIP)
        };
        let weapon = motion.armed.then(|| held().unwrap_or_else(between_hands));
        Posed {
            pose: full.moves(&globals).into(),
            left: weapon.and_then(|_| full.point(&globals, LEFT_POINT)),
            weapon,
        }
    }

    fn pose(&self, rig: &Rig, motion: &Motion, size: f32) -> Posed {
        let flat = self.velocity.with_y(0.0) / size;
        let speed = flat.length();
        let heading = flat.normalize_or(Vec3::Z);
        // De l'arrêt à la marche, sans à-coup.
        let moving = smooth(speed / 0.8) * (1.0 - self.air);
        let beat = (self.phase * TAU * 2.0).cos();

        let mut skeleton = Skeleton::new(rig);
        let bob = -0.05 * moving + 0.025 * beat * moving - 0.06 * self.air - 0.4 * motion.crouch;
        let twist = (self.phase * TAU).cos() * 0.12 * moving * heading.z;
        skeleton.turn(PELVIS, Vec3::Y * bob * size, Quat::from_rotation_y(-twist));

        // Buste : penché vers où l'on va, et vers où l'on vise.
        let lean = Quat::from_rotation_x(
            (0.1 + 0.16 * self.run) * moving * heading.z * (speed / 5.5).min(1.5),
        ) * Quat::from_rotation_z(-0.06 * moving * heading.x);
        let bend = Quat::from_rotation_x(-motion.pitch * 0.35);
        let shoulders = Quat::from_rotation_y(if motion.armed { 0.0 } else { twist * 1.5 });
        skeleton.follow(TORSO, PELVIS, shoulders * lean * bend);
        skeleton.follow(HEAD, TORSO, Quat::from_rotation_x(-motion.pitch * 0.8));

        for side in 0..2 {
            self.leg(&mut skeleton, side, heading, speed, moving, size);
        }
        let weapon = if motion.armed {
            Some(self.hold(&mut skeleton, motion, beat * moving, size))
        } else {
            for side in 0..2 {
                self.swing(&mut skeleton, side, moving, speed, size);
            }
            None
        };
        Posed {
            pose: Arc::from(skeleton.pose()),
            weapon,
            left: None,
        }
    }

    /// Une jambe : le pied au sol recule avec lui, puis revient en l'air.
    fn leg(
        &self,
        skeleton: &mut Skeleton,
        side: usize,
        heading: Vec3,
        speed: f32,
        moving: f32,
        size: f32,
    ) {
        let segment = LEG + side * 3;
        let rest = skeleton.rig.pivots[segment + 2];
        let (along, lift, tip) = step(
            (self.phase + side as f32 * 0.5).fract(),
            speed,
            stride(speed, heading),
        );
        // En l'air : une jambe en avant, l'autre en arrière, repliées.
        let tuck = if side == 0 {
            Vec3::new(0.0, 0.26, 0.16)
        } else {
            Vec3::new(0.0, 0.14, -0.2)
        };
        let offset = (heading * along + Vec3::Y * lift) * moving + tuck * self.air;
        skeleton.reach(segment, PELVIS, rest + offset * size, Vec3::Z);
        let tip = tip * moving * heading.z + 0.35 * self.air;
        skeleton.follow(segment + 2, segment + 1, Quat::from_rotation_x(tip));
    }

    /// Bras ballants, à l'opposé des jambes.
    fn swing(&self, skeleton: &mut Skeleton, side: usize, moving: f32, speed: f32, size: f32) {
        let segment = ARM + side * 3;
        let shoulder = skeleton.place(segment, TORSO);
        let outward = if side == 0 { 1.0 } else { -1.0 };
        let wave = -((self.phase + side as f32 * 0.5) * TAU).cos() * moving;
        let effort = (speed / 5.5).min(1.4);
        let length = skeleton.length(segment);
        let hand = Vec3::new(
            outward * 0.1,
            -0.9 + 0.3 * moving * effort,
            0.1 + (0.45 * wave + 0.12 * moving) * effort,
        );
        let spread = Vec3::new(outward * 0.25, 0.25, 0.0) * self.air * size;
        skeleton.reach(
            segment,
            TORSO,
            shoulder + hand * length + spread,
            Vec3::new(outward * 0.3, 0.0, -1.0),
        );
        skeleton.follow_rigid(segment + 2, segment + 1);
    }

    /// Arme tenue à deux mains : épaulée, ou en travers du corps en course.
    fn hold(&self, skeleton: &mut Skeleton, motion: &Motion, beat: f32, size: f32) -> Mat4 {
        let [left, right] = [ARM, ARM + 3].map(|segment| skeleton.place(segment, TORSO));
        let chest = (left + right) * 0.5;
        let aim = Quat::from_rotation_x(-motion.pitch);
        let turn =
            aim * Quat::from_rotation_y(0.9 * self.run) * Quat::from_rotation_x(0.35 * self.run);
        let raised = aim * Vec3::new(-0.13, -0.13, 0.2 - 0.04 * motion.kick);
        let across = Vec3::new(-0.17, -0.3, 0.2);
        let grip = chest + (raised.lerp(across, self.run) + Vec3::Y * 0.012 * beat) * size;
        let fore = grip + turn * Vec3::new(0.0, 0.03, 0.24) * size;
        for (segment, hand, outward) in [(ARM + 3, grip, -1.0), (ARM, fore, 1.0)] {
            // Le poignet est un peu avant la paume.
            let shoulder = skeleton.place(segment, TORSO);
            let wrist = hand - (hand - shoulder).normalize_or_zero() * 0.07 * size;
            skeleton.reach(segment, TORSO, wrist, Vec3::new(outward * 0.7, -1.0, -0.3));
            skeleton.follow_rigid(segment + 2, segment + 1);
        }
        Mat4::from_scale_rotation_translation(Vec3::splat(size), turn, grip - turn * GRIP * size)
    }
}

/// Les deux directions des animations (tous les 45° ; 2 : à gauche) qui encadrent
/// cette vitesse, et leurs parts.
fn toward(flat: Vec3) -> [(usize, f32); 2] {
    let turn = flat.x.atan2(flat.z).rem_euclid(TAU) / (PI / 4.0);
    let (from, part) = (turn.floor() as usize % 8, turn.fract());
    [(from, 1.0 - part), ((from + 1) % 8, part)]
}

/// De même parmi les seules directions `known` : la plus proche de chaque côté.
fn between(known: &[usize], flat: Vec3) -> [(usize, f32); 2] {
    let turn = flat.x.atan2(flat.z).rem_euclid(TAU) / (PI / 4.0);
    let near = |far: &dyn Fn(usize) -> f32| {
        let ways = known.iter().map(|way| (*way, far(*way)));
        ways.min_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or((0, 0.0))
    };
    let (from, past) = near(&|way| (turn - way as f32).rem_euclid(8.0));
    let (to, left) = near(&|way| (way as f32 - turn).rem_euclid(8.0));
    let part = if past + left > 0.0 {
        past / (past + left)
    } else {
        0.0
    };
    [(from, 1.0 - part), (to, part)]
}

/// Animations de course et de sprint, par direction (45° chacune).
const RUNS: [&str; 8] = [
    "run_0", "run_1", "run_2", "run_3", "run_4", "run_5", "run_6", "run_7",
];
const CROUCHED: [&str; 8] = [
    "crouch_0", "crouch_1", "crouch_2", "crouch_3", "crouch_4", "crouch_5", "crouch_6", "crouch_7",
];
const SPRINTS: [&str; 8] = ["sprint_0", "sprint_1", "", "", "", "", "", "sprint_7"];
/// Vitesse du sprint par rapport à la course.
pub const SPRINT: f32 = 1.5;
/// Du poignet à la paume, en mètres.
const PALM: f32 = 0.09;

/// Point d'attache de l'arme tenue en main.
pub const WEAPON_POINT: &str = "hardpoint_000A";
/// De même, dans la main gauche.
pub const LEFT_POINT: &str = "hardpoint_000B";

/// Bouts des canons d'un robot qui n'a pas de mains.
const BARRELS: [&str; 2] = ["hardpoint_0005", "hardpoint_0007"];

/// Bouts des canons, dans le repère du corps en pose de référence.
pub fn barrels(full: &Armature) -> Vec<Vec3> {
    let rest: Vec<Local> = full.bones.iter().map(|bone| bone.rest).collect();
    let rest = full.globals(&rest);
    let ends = BARRELS.iter().filter_map(|name| full.point(&rest, name));
    ends.map(|end| end.w_axis.truncate()).collect()
}

/// Part d'une action (rechargement) dans la pose, selon son avancée : elle
/// arrive et repart sans à-coup.
pub fn presence(part: f32) -> f32 {
    smooth(part.min(1.0 - part) / 0.08)
}

/// Ajoute à la pose le recul des derniers tirs. Renvoie faux si ce squelette
/// n'en a pas l'animation.
pub fn recoil(full: &Armature, pose: &mut [Local], shot: Option<Firing>) -> bool {
    if let Some(shot) = shot
        && let Some(clip) = full.clips.get(shot.clip())
    {
        let shares = shot.shares(clip.duration());
        let shares = shares.into_iter().map(|(at, w)| (clip, at, w)).collect();
        superpose(full, pose, shares);
    }
    full.clips.contains_key("fire") && full.clips.contains_key("idle")
}

/// Ajoute à la pose ce que des animations changent par rapport à l'arrêt.
fn superpose<'a>(full: &'a Armature, pose: &mut [Local], mut shares: Vec<(&'a Clip, f32, f32)>) {
    let Some(idle) = full.clips.get("idle").filter(|_| !shares.is_empty()) else {
        return;
    };
    let rest = 1.0 - shares.iter().map(|(.., weight)| weight).sum::<f32>();
    shares.push((idle, 0.0, rest.max(0.0)));
    let action = blend(full, &shares);
    let base = blend(full, &[(idle, 0.0, 1.0)]);
    for ((local, action), base) in pose.iter_mut().zip(action).zip(base) {
        local.turn = (local.turn * base.turn.inverse() * action.turn).normalize();
        local.place += action.place - base.place;
        local.scale += action.scale - base.scale;
    }
}

/// Le buste recharge ; les jambes continuent.
fn reload(full: &skeleton::Skeleton, pose: &mut [Local], part: f32) {
    let Some(clip) = full.clips.get("reload") else {
        return;
    };
    let action = blend(full, &[(clip, part, 1.0)]);
    overlay(full, pose, &action, presence(part));
}

/// Met le buste de `action` sur `pose`, avec ce poids ; les jambes ne
/// changent pas.
fn overlay(full: &skeleton::Skeleton, pose: &mut [Local], action: &[Local], weight: f32) {
    if weight < 1e-3 {
        return;
    }
    // Le bassin tourne avec la course : le buste garde pourtant
    // l'orientation qu'il a dans l'animation, donc l'arme aussi.
    let (torso, carried) = &full.torso;
    let turn = |matrix: Mat4| matrix.to_scale_rotation_translation().1;
    let parent = full.bones[*torso].parent;
    let base = full.bones[*torso].base;
    let holder = turn(parent.map_or(base, |parent| full.globals(pose)[parent]));
    let wanted = holder.inverse() * turn(full.globals(action)[*torso]);
    for (index, (local, action)) in pose.iter_mut().zip(action).enumerate() {
        if carried[index] {
            let to = if index == *torso { wanted } else { action.turn };
            local.turn = local.turn.slerp(to, weight);
            local.place = local.place.lerp(action.place, weight);
            local.scale = local.scale.lerp(action.scale, weight);
        }
    }
}

/// Mêle des animations : chacune à son avancée (0 à 1), avec son poids.
pub fn blend(full: &Armature, shares: &[(&Clip, f32, f32)]) -> Vec<Local> {
    let total: f32 = shares.iter().map(|(_, _, weight)| weight).sum();
    if total <= 0.0 {
        return full.bones.iter().map(|bone| bone.rest).collect();
    }
    let zero = Local {
        place: Vec3::ZERO,
        turn: Quat::from_xyzw(0.0, 0.0, 0.0, 0.0),
        scale: Vec3::ZERO,
    };
    let mut pose = vec![zero; full.bones.len()];
    for (clip, part, weight) in shares {
        let weight = weight / total;
        for (frame, share) in clip.around(*part) {
            let weight = weight * share;
            for (sum, local) in pose.iter_mut().zip(frame) {
                sum.place += local.place * weight;
                sum.scale += local.scale * weight;
                // Quaternions du même côté, pour que leur somme ait un sens.
                let side = if sum.turn.dot(local.turn) < 0.0 {
                    -weight
                } else {
                    weight
                };
                sum.turn += local.turn * side;
            }
        }
    }
    for local in &mut pose {
        local.turn = if local.turn.length_squared() > 1e-6 {
            local.turn.normalize()
        } else {
            Quat::IDENTITY
        };
    }
    pose
}

/// Poignée de l'arme, dans le repère de son modèle.
const GRIP: Vec3 = Vec3::new(0.0, -0.07, -0.05);

/// Longueur d'un cycle (deux pas) à cette vitesse, en mètres ; plus courte de
/// côté, où les jambes se croisent.
fn stride(speed: f32, heading: Vec3) -> f32 {
    (1.0 + 0.31 * speed) * (1.0 - 0.35 * heading.x.abs())
}

/// Place d'un pied dans son cycle : distance vers l'avant, hauteur, et
/// bascule de la pointe vers le bas.
fn step(phase: f32, speed: f32, stride: f32) -> (f32, f32, f32) {
    // Part du cycle passée au sol : plus on va vite, moins il y en a.
    let ground = (0.62 - 0.04 * speed).clamp(0.3, 0.6);
    let reach = stride * ground;
    if phase < ground {
        return (reach * (0.5 - phase / ground), 0.0, 0.0);
    }
    let part = (phase - ground) / (1.0 - ground);
    let height = 0.08 + 0.035 * speed.min(9.0);
    let lift = (part * PI).sin() * height;
    // Talon levé au départ, pointe relevée à l'arrivée.
    let tip = (part * PI).sin() * (1.0 - 1.6 * part) * (0.3 + 0.12 * speed.min(6.0));
    (reach * (smooth(part) - 0.5), lift, tip)
}

pub fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Articulations en cours de placement : pour chaque segment, où est son
/// point de rotation et de combien il a tourné.
struct Skeleton<'a> {
    rig: &'a Rig,
    places: [Vec3; SEGMENTS],
    turns: [Quat; SEGMENTS],
}

impl<'a> Skeleton<'a> {
    fn new(rig: &'a Rig) -> Self {
        Self {
            rig,
            places: rig.pivots,
            turns: [Quat::IDENTITY; SEGMENTS],
        }
    }

    fn turn(&mut self, segment: usize, shift: Vec3, turn: Quat) {
        self.places[segment] = self.rig.pivots[segment] + shift;
        self.turns[segment] = turn;
    }

    /// Place d'un segment porté par `parent`.
    fn place(&self, segment: usize, parent: usize) -> Vec3 {
        let arm = self.rig.pivots[segment] - self.rig.pivots[parent];
        self.places[parent] + self.turns[parent] * arm
    }

    /// Porté par `parent`, avec sa propre orientation (repère du personnage).
    fn follow(&mut self, segment: usize, parent: usize, turn: Quat) {
        self.places[segment] = self.place(segment, parent);
        self.turns[segment] = turn;
    }

    /// Porté par `parent`, et orienté comme lui.
    fn follow_rigid(&mut self, segment: usize, parent: usize) {
        self.follow(segment, parent, self.turns[parent]);
    }

    /// Longueur d'un membre.
    fn length(&self, upper: usize) -> f32 {
        let [a, b, c] = [0, 1, 2].map(|part| self.rig.pivots[upper + part]);
        a.distance(b) + b.distance(c)
    }

    /// Plie un membre porté par `parent` pour amener son extrémité en
    /// `target`, le coude ou le genou vers `pole`.
    fn reach(&mut self, upper: usize, parent: usize, target: Vec3, pole: Vec3) {
        let [a, b, c] = [0, 1, 2].map(|part| self.rig.pivots[upper + part]);
        let root = self.place(upper, parent);
        let (first, second) = (a.distance(b), b.distance(c));
        let to = target - root;
        let distance = to
            .length()
            .clamp((first - second).abs() + 1e-3, (first + second) * 0.999);
        let along = to.normalize_or(Vec3::NEG_Y);
        let side = (pole - along * pole.dot(along)).normalize_or(along.any_orthonormal_vector());
        // Loi des cosinus : avancée puis écart du coude.
        let ahead = (first * first - second * second + distance * distance) / (2.0 * distance);
        let aside = (first * first - ahead * ahead).max(0.0).sqrt();
        let middle = root + along * ahead + side * aside;
        let end = root + along * distance;
        let upper_turn = turn_between(b - a, middle - root);
        let lower = upper_turn * (c - b);
        self.places[upper] = root;
        self.turns[upper] = upper_turn;
        self.places[upper + 1] = middle;
        self.turns[upper + 1] = turn_between(lower, end - middle) * upper_turn;
        self.places[upper + 2] = end;
    }

    fn pose(&self) -> [Mat4; SEGMENTS] {
        std::array::from_fn(|segment| {
            Mat4::from_rotation_translation(self.turns[segment], self.places[segment])
                * Mat4::from_translation(-self.rig.pivots[segment])
        })
    }
}

fn turn_between(from: Vec3, to: Vec3) -> Quat {
    Quat::from_rotation_arc(from.normalize_or(Vec3::Y), to.normalize_or(Vec3::Y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::robot;
    use std::collections::BTreeMap;

    const DT: f64 = 1.0 / 120.0;

    fn rig() -> Rig {
        robot().mesh.rig.clone().expect("le robot a un squelette")
    }

    /// Place d'une articulation dans une pose.
    fn joint(rig: &Rig, pose: &Pose, segment: usize) -> Vec3 {
        pose[segment].transform_point3(rig.pivots[segment])
    }

    #[test]
    fn standing_still_keeps_the_feet_in_place() {
        let rig = rig();
        let mut animator = Animator::default();
        for index in 0..60 {
            let posed = animator.update(&rig, &Motion::default(), f64::from(index) * DT);
            for foot in [LEG + 2, LEG + 5] {
                assert!(joint(&rig, &posed.pose, foot).distance(rig.pivots[foot]) < 0.01);
            }
        }
    }

    /// Dans toutes les directions et à toutes les allures, un pied posé ne
    /// glisse pas sur le sol.
    #[test]
    fn planted_feet_do_not_slide() {
        let rig = rig();
        for (speed, direction) in [
            (1.5, 0.0f32),
            (5.5, 0.0),
            (5.5, 1.57),
            (5.5, PI),
            (8.25, 0.0),
        ] {
            let mut animator = Animator::default();
            let velocity = Vec3::new(direction.sin(), 0.0, direction.cos()) * speed;
            let (mut last, mut planted, mut slid) = ([None; 2], 0, 0.0f32);
            for index in 0..600u32 {
                let now = f64::from(index) * DT;
                let motion = Motion {
                    position: velocity * now as f32,
                    ..default()
                };
                let posed = animator.update(&rig, &motion, now);
                for (side, last) in last.iter_mut().enumerate() {
                    let foot = LEG + side * 3 + 2;
                    let local = joint(&rig, &posed.pose, foot);
                    let world = motion.position + local;
                    let low = local.y < rig.pivots[foot].y + 0.0005;
                    if let Some(before) = last.filter(|_| low && index > 120) {
                        planted += 1;
                        slid = slid.max(world.distance(before));
                    }
                    *last = low.then_some(world);
                }
            }
            assert!(planted > 100, "{speed} m/s : {planted}");
            // Moins du quart du chemin parcouru en une image.
            assert!(slid < speed * DT as f32 * 0.25, "{speed} m/s : {slid}");
        }
    }

    /// Les membres gardent leur longueur, quoi que fasse le personnage.
    #[test]
    fn limbs_keep_their_length() {
        let rig = rig();
        let mut animator = Animator::default();
        for index in 0..400u32 {
            let t = index as f32 * 0.02;
            let motion = Motion {
                position: Vec3::new(t.sin() * 3.0, (t * 2.0).sin().max(0.0), t * 5.0),
                yaw: t,
                pitch: (t * 1.7).sin() * 1.5,
                sprinting: index % 100 > 50,
                armed: index % 80 > 40,
                ..default()
            };
            let posed = animator.update(&rig, &motion, f64::from(index) * 0.02);
            assert_eq!(posed.weapon.is_some(), motion.armed);
            for limb in [ARM, ARM + 3, LEG, LEG + 3] {
                for part in 0..2 {
                    let place = |segment| joint(&rig, &posed.pose, segment);
                    let length = place(limb + part).distance(place(limb + part + 1));
                    let rest = rig.pivots[limb + part].distance(rig.pivots[limb + part + 1]);
                    assert!((length - rest).abs() < 1e-3, "{limb} {part}");
                }
            }
            assert!(posed.pose.iter().all(|m| m.is_finite()));
        }
    }

    /// Arme en joue : les deux mains la tiennent, dans l'axe du regard.
    #[test]
    fn the_weapon_points_where_the_character_looks() {
        let rig = rig();
        for pitch in [-0.8f32, 0.0, 0.8] {
            let motion = Motion {
                pitch,
                armed: true,
                ..default()
            };
            let posed = Animator::default().update(&rig, &motion, 0.0);
            let weapon = posed.weapon.unwrap();
            let barrel = weapon.transform_vector3(Vec3::Z).normalize();
            assert!((barrel.y - pitch.sin()).abs() < 1e-3);
            let grip = weapon.transform_point3(GRIP);
            let hand = joint(&rig, &posed.pose, ARM + 5);
            assert!(
                hand.distance(grip) < 0.12,
                "{pitch} : {}",
                hand.distance(grip)
            );
        }
    }

    /// Un robot flottant : deux os, un canon, et un balancement.
    #[test]
    fn a_body_without_legs_sways_out_of_step() {
        use client_assets::skeleton::{Bone, Points, Tracks};
        let bone = |parent: Option<usize>| Bone {
            parent,
            base: Mat4::IDENTITY,
            rest: Local {
                place: Vec3::Y,
                turn: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
            segment: 0,
        };
        let mut tracks = vec![Tracks::default(); 2];
        tracks[1].places = vec![(0.0, Vec3::Y), (2.0, Vec3::Y * 2.0)];
        let clips = BTreeMap::from([("sway".to_owned(), tracks)]);
        let gun = (1, Mat4::from_translation(Vec3::Z));
        let points = Points::from([("hardpoint_0005".to_owned(), gun)]);
        let full = Armature::new(vec![bone(None), bone(Some(0))], clips, points).unwrap();
        assert_eq!(barrels(&full), [Vec3::new(0.0, 2.0, 1.0)]);
        let mut animator = Animator::default();
        let first = animator.sway(&full, 0, 0.0).unwrap();
        assert!(first[1].w_axis.y.abs() < 1e-4);
        // Entre deux mises à jour, la même pose : rien à refaire au rendu.
        let same = animator.sway(&full, 0, REFRESH * 0.5).unwrap();
        assert!(Arc::ptr_eq(&first, &same));
        let later = animator.sway(&full, 0, 1.0).unwrap();
        assert!((later[1].w_axis.y - 0.5).abs() < 0.05, "{:?}", later[1]);
        let other = Animator::default().sway(&full, 1, 1.0).unwrap();
        assert!((other[1].w_axis.y - later[1].w_axis.y).abs() > 0.1);
    }

    /// Squelette complet du robot : un os par segment, et des animations
    /// simples où seul le bassin bouge.
    fn animated() -> Rig {
        use client_assets::skeleton::{Bone, Points, Skeleton, Tracks};
        let mut rig = rig();
        let parents = [
            None,
            Some(PELVIS),
            Some(TORSO),
            Some(TORSO),
            Some(3),
            Some(4),
            Some(TORSO),
            Some(6),
            Some(7),
            Some(PELVIS),
            Some(9),
            Some(10),
            Some(PELVIS),
            Some(12),
            Some(13),
        ];
        let bones: Vec<Bone> = parents
            .iter()
            .enumerate()
            .map(|(index, parent)| Bone {
                parent: *parent,
                base: Mat4::IDENTITY,
                rest: Local {
                    place: rig.pivots[index] - parent.map_or(Vec3::ZERO, |p| rig.pivots[p]),
                    turn: Quat::IDENTITY,
                    scale: Vec3::ONE,
                },
                segment: index as u8,
            })
            .collect();
        let clip = |height: f32, end: f32| {
            let mut tracks = vec![Tracks::default(); bones.len()];
            tracks[0].places = vec![(0.0, Vec3::Y * height), (end, Vec3::Y * height)];
            tracks
        };
        let mut clips: BTreeMap<_, _> = RUNS
            .iter()
            .enumerate()
            .map(|(direction, name)| ((*name).to_owned(), clip(2.0 + direction as f32, 0.6)))
            .collect();
        clips.insert("idle".into(), clip(1.0, 1.0));
        clips.insert("sprint_0".into(), clip(20.0, 0.5));
        for (name, height) in [
            ("sprint_jump_0", 25.0),
            ("sprint_fall_0", 30.0),
            ("jump_0", 32.0),
            ("fall_0", 32.0),
            ("jump_2", 60.0),
            ("fall_2", 60.0),
            ("jump_6", 70.0),
            ("fall_6", 70.0),
        ] {
            clips.insert(name.into(), clip(height, 0.4));
        }
        clips.insert("crouch_idle".into(), clip(40.0, 0.5));
        clips.insert("crouch_0".into(), clip(50.0, 0.5));
        // Rechargement : le buste se tourne d'un quart.
        let mut tracks = vec![Tracks::default(); bones.len()];
        tracks[TORSO].turns = vec![(0.0, Quat::from_rotation_y(PI / 2.0)); 2];
        tracks[TORSO].turns[1].0 = 1.0;
        clips.insert("reload".into(), tracks);
        let points = Points::from([(WEAPON_POINT.into(), (ARM + 5, Mat4::IDENTITY))]);
        rig.skeleton = Armature::new(bones, clips, points).and_then(Skeleton::new);
        rig
    }

    /// Hauteur du bassin après une seconde à cette vitesse : elle dit quelles
    /// animations sont jouées.
    fn played(velocity: Vec3, sprinting: bool) -> f32 {
        let motion = Motion {
            airborne: Some(false),
            sprinting,
            ..default()
        };
        settled(velocity, motion)
    }

    fn settled(velocity: Vec3, motion: Motion) -> f32 {
        let rig = animated();
        let mut animator = Animator::default();
        let mut height = 0.0;
        for index in 0..240u32 {
            let now = f64::from(index) * DT;
            let motion = Motion {
                position: velocity * now as f32,
                ..motion
            };
            let posed = animator.update(&rig, &motion, now);
            height = joint(&rig, &posed.pose, PELVIS).y;
        }
        height
    }

    #[test]
    fn clips_follow_the_direction_and_speed() {
        let near = |a: f32, b: f32| assert!((a - b).abs() < 0.05, "{a} au lieu de {b}");
        near(played(Vec3::ZERO, false), 1.0);
        near(played(Vec3::Z * 5.5, false), 2.0);
        near(played(Vec3::X * 5.5, false), 4.0);
        near(played(Vec3::NEG_Z * 5.5, false), 6.0);
        near(played(Vec3::NEG_X * 5.5, false), 8.0);
        // À mi-chemin entre l'avant et l'avant gauche.
        let half = Quat::from_rotation_y(PI / 8.0) * Vec3::Z;
        near(played(half * 5.5, false), 2.5);
        near(played(Vec3::Z * 8.25, true), 20.0);
    }

    /// Regard vers le haut : le buste et l'arme se lèvent, pas les jambes.
    #[test]
    fn aiming_bends_the_torso_only() {
        let rig = animated();
        let motion = Motion {
            pitch: 0.6,
            armed: true,
            ..default()
        };
        let posed = Animator::default().update(&rig, &motion, 0.0);
        let up = posed.pose[HEAD].transform_vector3(Vec3::Z);
        assert!((up.y - 0.6f32.sin()).abs() < 1e-3, "{up}");
        assert!(posed.pose[LEG].transform_vector3(Vec3::Z).y.abs() < 1e-4);
        let barrel = posed.weapon.unwrap().transform_vector3(Vec3::Z);
        assert!((barrel.y - 0.6f32.sin()).abs() < 1e-3);
    }

    /// Rechargement : le buste seul le joue, et l'arme reste dans la main.
    #[test]
    fn reloading_moves_the_upper_body_and_the_weapon() {
        let rig = animated();
        let pose = |reload| {
            let motion = Motion {
                armed: true,
                reload,
                ..default()
            };
            Animator::default().update(&rig, &motion, 0.0)
        };
        let (still, half) = (pose(None), pose(Some(0.5)));
        let ahead = |posed: &Posed, segment: usize| posed.pose[segment].transform_vector3(Vec3::Z);
        assert!(ahead(&still, HEAD).z > 0.99);
        assert!(ahead(&half, HEAD).x > 0.99, "{}", ahead(&half, HEAD));
        assert!(ahead(&half, LEG).z > 0.99);
        for posed in [&still, &half] {
            let hand = joint(&rig, &posed.pose, ARM + 5);
            let weapon = posed.weapon.unwrap().w_axis.truncate();
            assert!(weapon.distance(hand) < 1e-4);
        }
        // Au début et à la fin : la pose d'avant.
        for part in [0.0, 1.0] {
            assert!(ahead(&pose(Some(part)), HEAD).z > 0.99);
        }
    }

    /// Un saut pendant un sprint garde le buste penché, et l'accroupi a ses
    /// propres animations.
    #[test]
    fn sprint_jumps_and_crouching_have_their_own_clips() {
        let near = |a: f32, b: f32| assert!((a - b).abs() < 0.05, "{a} au lieu de {b}");
        let hop = Motion {
            airborne: Some(true),
            sprinting: true,
            ..default()
        };
        near(settled(Vec3::Z * 8.25, hop), 30.0);
        let low = Motion {
            airborne: Some(false),
            crouch: 1.0,
            ..default()
        };
        near(settled(Vec3::ZERO, low), 40.0);
        near(settled(Vec3::Z * CROUCH_SPEED, low), 50.0);
    }

    /// Gauche puis droite en l'air : le corps garde le saut du départ.
    #[test]
    fn changing_direction_in_the_air_keeps_the_jump() {
        let rig = animated();
        let mut animator = Animator::default();
        let mut position = Vec3::ZERO;
        for index in 0..180u32 {
            let airborne = index >= 90;
            position += Vec3::X * if airborne { -6.0 } else { 6.0 } * DT as f32;
            let motion = Motion {
                position,
                airborne: Some(airborne),
                ..default()
            };
            let posed = animator.update(&rig, &motion, f64::from(index) * DT);
            if index > 150 {
                let height = joint(&rig, &posed.pose, PELVIS).y;
                assert!((height - 60.0).abs() < 0.5, "{height}");
            }
        }
    }

    /// L'animation d'un bond ne joue sur le corps que s'il est allé au bout.
    #[test]
    fn a_wall_cuts_the_lunge() {
        let cast = |reach| Cast {
            slot: 0,
            age: 0.1,
            toward: Vec3::Z,
            length: None,
            reach,
        };
        assert!(cast(1.0).fits() && !cast(0.6).fits());
    }

    /// Un bond arrêté court par un mur ne passe pas pour une course folle, ni
    /// une marche montée d'un coup pour un saut.
    #[test]
    fn a_blocked_dash_is_not_a_run() {
        let rig = animated();
        let mut animator = Animator::default();
        for index in 0..30u32 {
            let gone = if index < 10 { 0.0 } else { 0.4 };
            let since = (index as f32 - 10.0) * DT as f32;
            let motion = Motion {
                position: Vec3::new(0.0, gone, gone),
                airborne: Some(false),
                cast: (index >= 10).then_some(Cast {
                    slot: 0,
                    age: since,
                    toward: Vec3::Z,
                    length: None,
                    reach: 0.05,
                }),
                ..default()
            };
            animator.update(&rig, &motion, f64::from(index) * DT);
            assert!(animator.speed < 0.1 && animator.leap.is_none(), "{index}");
        }
    }

    /// Toucher le sol se retient avec sa force ; descendre une marche, presque
    /// pas.
    #[test]
    fn a_landing_is_as_strong_as_the_fall() {
        let rig = animated();
        let force = |drop: f32| {
            let mut animator = Animator::default();
            for index in 0..80u32 {
                let height = (1.0 - index as f32 * DT as f32 * drop).max(0.0);
                let motion = Motion {
                    position: Vec3::Y * height,
                    airborne: Some(height > 0.0),
                    ..default()
                };
                animator.update(&rig, &motion, f64::from(index) * DT);
            }
            animator.landed.map(|landed| landed.force)
        };
        assert_eq!(force(8.0), Some(1.0));
        assert!(force(1.0).is_none_or(|force| force < 0.2));
    }

    /// Saut maintenu : chaque rebond rejoue l'envol, même si le sol n'est
    /// jamais vu entre deux.
    #[test]
    fn every_bounce_starts_a_new_jump() {
        let rig = animated();
        let mut animator = Animator::default();
        let mut starts = Vec::new();
        for index in 0..250u32 {
            let time = index as f32 * DT as f32;
            let since = time % 0.8;
            let motion = Motion {
                position: Vec3::Y * (6.0 * since - 7.5 * since * since),
                airborne: Some(true),
                ..default()
            };
            animator.update(&rig, &motion, f64::from(index) * DT);
            starts.extend(animator.leap);
        }
        starts.dedup();
        assert!(starts.len() >= 3, "{starts:?}");
    }

    /// Sauts connus devant, à gauche et à droite seulement.
    #[test]
    fn missing_jump_directions_use_the_nearest_ones() {
        let share = |flat| between(&[0, 2, 6], flat);
        assert_eq!(share(Vec3::Z)[0], (0, 1.0));
        for (flat, ways) in [(Vec3::X + Vec3::Z, (0, 2)), (Vec3::NEG_Z, (2, 6))] {
            let [(from, a), (to, b)] = share(flat);
            assert_eq!((from, to), ways);
            assert!((a - 0.5).abs() < 1e-5 && (b - 0.5).abs() < 1e-5);
        }
    }

    /// Accroupi, de gauche à droite : ni retour à l'arrêt, ni saut de pose.
    #[test]
    fn turning_back_while_crouched_stays_in_the_walk() {
        let rig = animated();
        let mut animator = Animator::default();
        let mut position = Vec3::ZERO;
        let mut last = [0.0; 8];
        for index in 0..240u32 {
            let side = if index < 120 { 1.0 } else { -1.0 };
            position += Vec3::X * side * CROUCH_SPEED * DT as f32;
            let motion = Motion {
                position,
                crouch: 1.0,
                airborne: Some(false),
                ..default()
            };
            animator.update(&rig, &motion, f64::from(index) * DT);
            if index > 100 {
                assert!(animator.speed > 2.9, "{}", animator.speed);
                assert!((animator.ways.iter().sum::<f32>() - 1.0).abs() < 1e-3);
                assert!((animator.ways[2] - last[2]).abs() < 0.07);
            }
            last = animator.ways;
        }
        assert!(animator.ways[6] > 0.99);
    }

    /// Le recul s'ajoute à la pose en cours, puis disparaît.
    /// L'animation d'une capacité dure le temps imposé ; celles d'un bond
    /// s'ajoutent à la pose, selon sa direction.
    #[test]
    fn a_cast_plays_its_animations() {
        use client_assets::skeleton::{Bone, Points, Tracks};
        let moved = |by: Vec3| {
            vec![Tracks {
                places: vec![(0.0, by), (1.0, by)],
                ..Default::default()
            }]
        };
        let clips = [
            ("idle", Vec3::Y),
            ("ability1_0", Vec3::Y + Vec3::Z),
            ("ability1_2", Vec3::Y + Vec3::X),
            ("ability2", Vec3::Z * 3.0),
        ];
        let clips = clips.map(|(name, by)| (name.to_owned(), moved(by)));
        let bone = Bone {
            parent: None,
            base: Mat4::IDENTITY,
            rest: Local {
                place: Vec3::ZERO,
                turn: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
            segment: 0,
        };
        let full = Armature::new(vec![bone], clips.into(), Points::new()).unwrap();
        let cast = |slot, age, toward| Cast {
            slot,
            age,
            toward,
            length: (slot == 1).then_some(4.0),
            reach: 1.0,
        };
        let (_, part, weight) = cast(1, 2.0, Vec3::Z).whole(&full).unwrap();
        assert_eq!((part, weight), (0.5, 1.0));
        assert!(cast(1, 4.1, Vec3::Z).whole(&full).is_none());
        assert!(cast(0, 0.1, Vec3::Z).whole(&full).is_none());
        for (toward, by) in [(Vec3::Z, Vec3::Z), (Vec3::X, Vec3::X)] {
            let mut pose = blend(&full, &[(&full.clips["idle"], 0.0, 1.0)]);
            cast(0, 0.1, toward).over(&full, &mut pose);
            assert!(pose[0].place.distance(Vec3::Y + by) < 1e-5);
        }
    }

    #[test]
    fn a_shot_is_added_to_the_current_pose() {
        use client_assets::skeleton::{Bone, Points, Tracks};
        let still = |turn: f32| {
            vec![Tracks {
                turns: vec![(0.0, Quat::from_rotation_y(turn)); 2],
                ..default()
            }]
        };
        let mut clips =
            BTreeMap::from([("idle".to_owned(), still(0.3)), ("fire".into(), still(0.5))]);
        for tracks in clips.values_mut() {
            tracks[0].turns[1].0 = 0.4;
        }
        let bone = Bone {
            parent: None,
            base: Mat4::IDENTITY,
            rest: Local {
                place: Vec3::ZERO,
                turn: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
            segment: 0,
        };
        let full = Armature::new(vec![bone], clips, Points::new()).unwrap();
        let turned = |since: f32| {
            let mut pose = full.bones.iter().map(|bone| bone.rest).collect::<Vec<_>>();
            pose[0].turn = Quat::from_rotation_y(1.0);
            let mut ages = [f32::INFINITY; RECENT];
            ages[0] = since;
            let shot = Firing {
                rocket: false,
                ages,
            };
            assert!(recoil(&full, &mut pose, Some(shot)));
            pose[0].turn.to_euler(EulerRot::YXZ).0
        };
        assert!((turned(0.0) - 1.0).abs() < 1e-4);
        assert!((turned(0.35) - 1.2).abs() < 1e-3);
        assert!((turned(0.8) - 1.0).abs() < 1e-3);
    }
}
