// SPDX-License-Identifier: MIT
//! Armes et tirs, partagés par le client (prédiction) et le serveur
//! (autoritaire), comme le mouvement.
//!
//! Un tir est instantané : un rayon depuis les yeux du joueur, dans l'axe de
//! sa vue, jusqu'à la première surface ou cible. Les valeurs de l'arme sont
//! des données ([`Weapon`]) : un héros est d'abord un autre jeu de valeurs.

use crate::collision::{CollisionMesh, flags};
use crate::heroes::{Kit, Visor};
use crate::mover::Mover;
use crate::{GROUND, PlayerState};

/// Bouton : tirer.
pub const FIRE: u16 = 4;
/// Bouton : recharger.
pub const RELOAD: u16 = 8;
/// Bouton : lancer les roquettes.
pub const ROCKETS: u16 = 32;

/// Corps d'une cible : capsule verticale (rayon, bas et haut de son axe).
const BODY_RADIUS: f32 = 0.35;
const BODY_LOW: f32 = 0.35;
const BODY_HIGH: f32 = 1.1;
/// Tête : sphère (hauteur du centre, rayon).
const HEAD_HEIGHT: f32 = 1.62;
const HEAD_RADIUS: f32 = 0.2;

/// Valeurs d'une arme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Weapon {
    pub name: &'static str,
    /// Balles par tir. Deux : une arme dans chaque main, qui tirent ensemble
    /// vers le même point.
    pub rounds: u8,
    /// Dégâts d'un tir dans le corps, de près.
    pub damage: f32,
    /// Facteur dans la tête.
    pub head: f32,
    /// Secondes entre deux tirs.
    pub interval: f32,
    pub magazine: u8,
    /// Durée du rechargement, en secondes.
    pub reload: f32,
    /// Portée, en mètres.
    pub range: f32,
    /// Les dégâts baissent entre ces deux distances, jusqu'à la part `far`.
    pub falloff: [f32; 2],
    pub far: f32,
}

/// Fusil d'entraînement : valeurs de Prométhée, d'aucun héros.
pub const TRAINING_RIFLE: Weapon = Weapon {
    name: "Fusil d'entraînement",
    rounds: 1,
    damage: 20.0,
    head: 2.0,
    interval: 0.12,
    magazine: 30,
    reload: 1.5,
    range: 200.0,
    falloff: [25.0, 50.0],
    far: 0.5,
};

impl Weapon {
    /// Dégâts à `distance`, arrondis à l'entier.
    pub fn damage_at(&self, distance: f32, head: bool) -> u16 {
        let part = faded(distance, self.falloff, self.far);
        let damage = self.damage * part * if head { self.head } else { 1.0 };
        damage.round() as u16
    }
}

/// Part des dégâts qui reste à `distance` : tout avant `falloff`, `far` après.
pub fn faded(distance: f32, [near, end]: [f32; 2], far: f32) -> f32 {
    1.0 + (far - 1.0) * ((distance - near) / (end - near)).clamp(0.0, 1.0)
}

/// Arme en main : munitions, délai avant la balle suivante, fin du
/// rechargement.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WeaponState {
    pub ammo: u8,
    pub cooldown: f32,
    /// Secondes restantes de rechargement ; 0 : ne recharge pas.
    pub reload: f32,
    /// Secondes avant les prochaines roquettes ; 0 : prêtes.
    pub rockets: f32,
}

/// Ce qui part pendant un pas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fired {
    pub bullet: bool,
    pub rocket: bool,
    /// Bouton de la capacité déclenchée ([`crate::abilities`]) ; 0 : aucune.
    pub ability: u16,
    /// Capacité ultime.
    pub ultimate: bool,
}

impl WeaponState {
    pub fn full(weapon: &Weapon) -> Self {
        Self {
            ammo: weapon.magazine,
            ..Self::default()
        }
    }

    /// Avance d'un pas l'arme et les roquettes de `kit` ; `reload` remplace la
    /// durée de son rechargement.
    pub fn step(&mut self, kit: &Kit, buttons: u16, dt: f32, reload: Option<f32>) -> Fired {
        let weapon = Weapon {
            reload: reload.unwrap_or(kit.weapon.reload),
            ..kit.weapon
        };
        let mut fired = Fired {
            bullet: self.advance(&weapon, buttons, dt),
            ..Fired::default()
        };
        self.rockets = (self.rockets - dt).max(0.0);
        if let Some(rockets) = &kit.rockets
            && buttons & ROCKETS != 0
            && self.rockets == 0.0
        {
            self.rockets = rockets.cooldown;
            fired.rocket = true;
        }
        fired
    }

    /// Avance l'arme d'un pas ; vrai si une balle part (une au plus par pas).
    pub fn advance(&mut self, weapon: &Weapon, buttons: u16, dt: f32) -> bool {
        if self.reload > 0.0 {
            self.reload -= dt;
            if self.reload > 0.0 {
                return false;
            }
            *self = Self {
                rockets: self.rockets,
                ..Self::full(weapon)
            };
        }
        // Le reste négatif est gardé d'un pas à l'autre : la cadence moyenne
        // est juste même si l'intervalle n'est pas un multiple du pas.
        self.cooldown = (self.cooldown - dt).max(-dt);
        let asked = buttons & RELOAD != 0 && self.ammo < weapon.magazine;
        if asked || self.ammo == 0 {
            self.reload = weapon.reload;
            return false;
        }
        if buttons & FIRE == 0 {
            self.cooldown = self.cooldown.max(0.0);
            return false;
        }
        if self.cooldown > 0.0 {
            return false;
        }
        self.cooldown += weapon.interval;
        self.ammo = self.ammo.saturating_sub(weapon.rounds);
        true
    }

    /// Même état, aux arrondis près.
    pub fn agrees(&self, other: &Self) -> bool {
        self.ammo == other.ammo
            && (self.cooldown - other.cooldown).abs() < 1e-3
            && (self.reload - other.reload).abs() < 1e-3
            && (self.rockets - other.rockets).abs() < 1e-3
    }
}

/// Yeux d'un joueur et direction de sa vue (normalisée).
pub fn aim(state: &PlayerState, mover: &Mover) -> ([f32; 3], [f32; 3]) {
    let [x, y, z] = state.position;
    let (sin_yaw, cos_yaw) = state.yaw.sin_cos();
    let (sin_pitch, cos_pitch) = state.pitch.sin_cos();
    (
        [x, y + mover.eye_height(state.crouch), z],
        [sin_yaw * cos_pitch, sin_pitch, cos_yaw * cos_pitch],
    )
}

/// Milieu du corps d'une cible dont les pieds sont en `feet`.
pub fn middle([x, y, z]: [f32; 3]) -> [f32; 3] {
    [x, y + (BODY_LOW + BODY_HIGH) * 0.5, z]
}

/// Direction d'une balle guidée ([`Visor`]) : vers le corps de la cible la plus
/// proche du centre de la vue, parmi celles que rien ne cache. Aucune : `None`,
/// la balle suit le regard.
pub fn guided(
    (origin, direction): ([f32; 3], [f32; 3]),
    visor: &Visor,
    range: f32,
    world: Option<&CollisionMesh>,
    targets: impl IntoIterator<Item = (u32, [f32; 3])>,
) -> Option<[f32; 3]> {
    let edge = (visor.angle * 0.5).to_radians().cos();
    let mut best: Option<(f32, [f32; 3])> = None;
    for (id, feet) in targets {
        let to = middle(feet);
        let to = [0, 1, 2].map(|k| to[k] - origin[k]);
        let distance = dot(to, to).sqrt();
        if !(1e-3..=range).contains(&distance) {
            continue;
        }
        let toward = to.map(|k| k / distance);
        let center = dot(toward, direction);
        if center < edge || best.is_some_and(|(known, _)| known >= center) {
            continue;
        }
        // Le même rayon que la balle.
        let seen = trace(origin, toward, range, world, [(id, feet)]);
        if seen.target.is_some() {
            best = Some((center, toward));
        }
    }
    best.map(|(_, toward)| toward)
}

/// Ce qu'un tir a touché.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Impact {
    pub distance: f32,
    pub point: [f32; 3],
    /// Vers le tireur ; nulle si rien n'est touché.
    pub normal: [f32; 3],
    /// Cible touchée, et si c'est à la tête.
    pub target: Option<(u32, bool)>,
}

/// Premier obstacle du rayon (`direction` normalisée) : décor ou cible
/// (identifiant et position des pieds). Rien : le point à bout de portée.
/// Sans géométrie : sol plat.
pub fn trace(
    origin: [f32; 3],
    direction: [f32; 3],
    range: f32,
    world: Option<&CollisionMesh>,
    targets: impl IntoIterator<Item = (u32, [f32; 3])>,
) -> Impact {
    let at = |t: f32| [0, 1, 2].map(|k| origin[k] + direction[k] * t);
    let mut best = Impact {
        distance: range,
        point: at(range),
        normal: [0.0; 3],
        target: None,
    };
    let scenery = match world {
        // Les volumes qui ne bloquent que les joueurs laissent passer.
        Some(world) => world
            .raycast_past(origin, direction, range, flags::PLAYER_ONLY)
            .map(|hit| (hit.distance, hit.normal)),
        None => (direction[1] < 0.0)
            .then(|| ((GROUND - origin[1]) / direction[1], [0.0, 1.0, 0.0]))
            .filter(|(t, _)| (0.0..range).contains(t)),
    };
    if let Some((distance, normal)) = scenery {
        best.distance = distance;
        best.point = at(distance);
        best.normal = normal;
    }
    for (id, feet) in targets {
        let lift = |height: f32| [feet[0], feet[1] + height, feet[2]];
        let head = ray_sphere(origin, direction, lift(HEAD_HEIGHT), HEAD_RADIUS);
        let body = ray_capsule(origin, direction, feet);
        // À la tête si elle est atteinte avant le corps.
        let hit = match (head, body) {
            (Some(h), b) if b.is_none_or(|b| h <= b) => Some((h, true)),
            (_, b) => b.map(|b| (b, false)),
        };
        if let Some((distance, head)) = hit
            && distance < best.distance
        {
            best = Impact {
                distance,
                point: at(distance),
                normal: direction.map(|d| -d),
                target: Some((id, head)),
            };
        }
    }
    best
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Distance d'entrée dans une sphère (0 si l'on est dedans).
fn ray_sphere(origin: [f32; 3], direction: [f32; 3], center: [f32; 3], radius: f32) -> Option<f32> {
    let to = [0, 1, 2].map(|k| center[k] - origin[k]);
    let along = dot(to, direction);
    let inside = radius * radius - (dot(to, to) - along * along);
    if inside < 0.0 {
        return None;
    }
    let exit = along + inside.sqrt();
    (exit >= 0.0).then(|| (along - inside.sqrt()).max(0.0))
}

/// Distance d'entrée dans la capsule verticale du corps.
fn ray_capsule(origin: [f32; 3], direction: [f32; 3], feet: [f32; 3]) -> Option<f32> {
    let (low, high) = (feet[1] + BODY_LOW, feet[1] + BODY_HIGH);
    // Côté du cylindre, vu d'en haut.
    let (ox, oz) = (origin[0] - feet[0], origin[2] - feet[2]);
    let (dx, dz) = (direction[0], direction[2]);
    let a = dx * dx + dz * dz;
    let mut best: Option<f32> = None;
    if a > 1e-9 {
        let b = ox * dx + oz * dz;
        let inside = b * b - a * (ox * ox + oz * oz - BODY_RADIUS * BODY_RADIUS);
        if inside >= 0.0 {
            let (enter, exit) = ((-b - inside.sqrt()) / a, (-b + inside.sqrt()) / a);
            let t = enter.max(0.0);
            let y = origin[1] + direction[1] * t;
            if exit >= 0.0 && (low..=high).contains(&y) {
                best = Some(t);
            }
        }
    }
    for y in [low, high] {
        let center = [feet[0], y, feet[2]];
        if let Some(t) = ray_sphere(origin, direction, center, BODY_RADIUS) {
            best = Some(best.map_or(t, |b| b.min(t)));
        }
    }
    best
}

/// Cible touchée par un tir, selon le serveur.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    pub target: u32,
    pub damage: u16,
    pub head: bool,
    pub killed: bool,
}

/// Distance d'un point au corps d'une cible (0 : dedans).
pub fn body_distance(point: [f32; 3], feet: [f32; 3]) -> f32 {
    let height = (point[1] - feet[1]).clamp(BODY_LOW, HEAD_HEIGHT);
    let to = [
        point[0] - feet[0],
        point[1] - feet[1] - height,
        point[2] - feet[2],
    ];
    (dot(to, to).sqrt() - BODY_RADIUS).max(0.0)
}

/// Ce qu'annonce un [`Shot`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShotKind {
    /// Balle, instantanée : de `from` à `to`.
    #[default]
    Bullet,
    /// Départ d'une roquette, de `from` vers `to`.
    Launch,
    /// Explosion en `to`.
    Blast,
    /// Bombe lancée de `from` ; `to` : où elle serait une seconde plus tard,
    /// sans gravité.
    Throw,
    /// Bombe collée en `to`, sur une cible ou sur le décor.
    Stick,
    /// Explosion d'une bombe, en `to`.
    Burst,
    /// Cible de plus touchée par l'explosion d'une bombe.
    Shard,
    /// Cible de plus touchée par la dernière explosion.
    Splash,
    /// Balle lente qui part de `from` ; `to` : où le décor l'arrêtera.
    Bolt,
    /// Fin d'une balle lente, en `to`.
    Strike,
    /// Champ de soins posé en `to` ; `normal` : son rayon, puis sa durée.
    Field,
}

/// Un tir, tel que le serveur l'a jugé.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shot {
    /// Numéro croissant : un tir annoncé deux fois n'est compté qu'une.
    pub number: u32,
    pub kind: ShotKind,
    pub shooter: u32,
    pub from: [f32; 3],
    pub to: [f32; 3],
    /// Surface touchée ; nulle : rien, ou une cible.
    pub normal: [f32; 3],
    pub hit: Option<Hit>,
}

impl Shot {
    /// Charge ultime que gagne le tireur : les dégâts faits, sauf ceux de
    /// l'ultime elle-même.
    pub fn charge(&self) -> f32 {
        match self.kind {
            ShotKind::Stick | ShotKind::Burst | ShotKind::Shard | ShotKind::Strike => 0.0,
            _ => self.hit.map_or(0.0, |hit| f32::from(hit.damage)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 0.016;

    #[test]
    fn the_rate_of_fire_and_the_magazine_are_respected() {
        let weapon = TRAINING_RIFLE;
        let mut state = WeaponState::full(&weapon);
        let shots: Vec<usize> = (0..1000)
            .filter(|_| state.advance(&weapon, FIRE, DT))
            .collect();
        assert_eq!(shots[0], 0, "la première balle part tout de suite");
        // 30 balles à 0,12 s, malgré un pas de 16 ms qui n'y tombe pas juste.
        let burst = (shots[29] - shots[0]) as f32 * DT;
        assert!((burst - 29.0 * weapon.interval).abs() < 0.02, "{burst}");
        // Puis rechargement tout seul.
        let pause = (shots[30] - shots[29]) as f32 * DT;
        assert!((pause - weapon.reload).abs() < 0.06, "{pause}");
    }

    #[test]
    fn waiting_does_not_bank_shots_and_reload_is_refused_when_full() {
        let weapon = TRAINING_RIFLE;
        let mut state = WeaponState::full(&weapon);
        for _ in 0..500 {
            assert!(!state.advance(&weapon, RELOAD, DT));
        }
        assert_eq!(state, WeaponState::full(&weapon));
        assert!(state.advance(&weapon, FIRE, DT));
        assert!(!state.advance(&weapon, FIRE, DT));
        // Recharger avant la fin : plus de tir jusqu'au chargeur plein.
        state.advance(&weapon, RELOAD, DT);
        assert!(state.reload > 0.0);
        assert!(!state.advance(&weapon, FIRE, DT));
        for _ in 0..100 {
            state.advance(&weapon, 0, DT);
        }
        assert_eq!(state.ammo, weapon.magazine);
    }

    #[test]
    fn rockets_wait_for_their_cooldown_and_survive_a_reload() {
        let kit = crate::heroes::SOLDIER_76;
        let mut state = WeaponState::full(&kit.weapon);
        let launched: Vec<usize> = (0..1000)
            .filter(|_| state.step(&kit, FIRE | ROCKETS, DT, None).rocket)
            .collect();
        assert_eq!(launched[0], 0);
        let wait = (launched[1] - launched[0]) as f32 * DT;
        assert!((wait - 7.0).abs() < 0.04, "{wait}");
        assert_eq!(launched.len(), 3);
        let mut other = WeaponState::full(&TRAINING_RIFLE);
        assert!(
            !other
                .step(&crate::heroes::TRAINING, ROCKETS, DT, None)
                .rocket
        );
    }

    #[test]
    fn body_distance_is_measured_from_the_surface() {
        let feet = [0.0, 2.0, 0.0];
        assert_eq!(body_distance([0.1, 3.0, 0.0], feet), 0.0);
        assert!((body_distance([2.0, 3.0, 0.0], feet) - 1.65).abs() < 1e-5);
        assert!((body_distance([1.0, 2.0, 0.0], feet) - 0.7).abs() < 0.02);
    }

    #[test]
    fn damage_falls_with_distance() {
        let weapon = TRAINING_RIFLE;
        assert_eq!(weapon.damage_at(3.0, false), 20);
        assert_eq!(weapon.damage_at(3.0, true), 40);
        assert_eq!(weapon.damage_at(37.5, false), 15);
        assert_eq!(weapon.damage_at(150.0, false), 10);
    }

    #[test]
    fn shots_find_the_body_the_head_and_the_ground() {
        let shooter = PlayerState::at([0.0; 3]);
        let target = [(7, [0.0, 0.0, 10.0])];
        let shoot = |pitch: f32, yaw: f32| {
            let (origin, direction) = aim(
                &PlayerState {
                    pitch,
                    yaw,
                    ..shooter
                },
                &Mover::COMMON,
            );
            trace(origin, direction, 100.0, None, target)
        };
        let head = shoot((0.12f32 / 10.0).atan(), 0.0);
        assert_eq!(head.target, Some((7, true)));
        assert!((head.distance - 9.8).abs() < 0.02, "{head:?}");
        let body = shoot((-0.8f32 / 10.0).atan(), 0.0);
        assert_eq!(body.target, Some((7, false)));
        assert!((body.distance - 9.68).abs() < 0.03, "{body:?}");
        // À côté : le sol, loin derrière ; vers le ciel : rien.
        let ground = shoot(-0.1, 0.5);
        assert_eq!((ground.target, ground.normal), (None, [0.0, 1.0, 0.0]));
        assert!(ground.point[1].abs() < 1e-3);
        let sky = shoot(0.5, 0.0);
        assert_eq!((sky.distance, sky.normal), (100.0, [0.0; 3]));
        // Dans le dos : rien.
        assert_eq!(shoot(0.0, std::f32::consts::PI).target, None);
    }

    #[test]
    fn walls_stop_shots_but_player_barriers_do_not() {
        let wall = |z: f32| [[-5.0, 0.0, z], [5.0, 0.0, z], [5.0, 5.0, z], [-5.0, 5.0, z]];
        let mesh = |rule: u8| {
            CollisionMesh::with_flags(
                wall(5.0).to_vec(),
                vec![[0, 1, 2], [0, 2, 3]],
                vec![rule; 2],
            )
        };
        let (origin, direction) = aim(&PlayerState::at([0.0; 3]), &Mover::COMMON);
        let shoot = |mesh: &CollisionMesh| {
            trace(
                origin,
                direction,
                100.0,
                Some(mesh),
                [(7, [0.0, 0.0, 10.0])],
            )
        };
        let stopped = shoot(&mesh(0));
        assert_eq!(stopped.target, None);
        assert!((stopped.distance - 5.0).abs() < 1e-3);
        assert!(shoot(&mesh(flags::PLAYER_ONLY)).target.is_some());
    }
}
