// SPDX-License-Identifier: MIT
//! L'espace où l'on écoute, mesuré par des rayons dans la collision de la carte.
//!
//! Overwatch distingue les lieux ouverts, à demi ouverts et confinés, et
//! étouffe ce qui est derrière un mur ; il le fait aussi avec des rayons.
//! Les seuils et les dosages, eux, sont choisis ici, à régler à l'oreille.

use bevy::math::Vec3;
use client_assets::sounds::Place;
use promethee_sim::collision::{CollisionMesh, flags};

/// Portée des rayons, en mètres : au-delà, plus rien ne renvoie le son.
const REACH: f32 = 40.0;
/// Rayons d'une mesure complète.
const RAYS: usize = 32;
/// Rayons lancés à chaque pas : une mesure s'étale sur huit.
const PER_STEP: usize = 4;

/// Pas immobiles après lesquels la mesure ne bouge plus, même adoucie.
pub(crate) const TURNS: usize = 5 * RAYS / PER_STEP;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Open,
    HalfOpen,
    Confined,
}

/// Ce qu'entendent les oreilles à un endroit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Space {
    /// Part du ciel et des côtés que rien ne ferme, de 0 à 1.
    pub open: f32,
    /// Distance moyenne des surfaces touchées, en mètres.
    pub size: f32,
}

impl Default for Space {
    /// Dehors, sans rien autour.
    fn default() -> Self {
        Self {
            open: 1.0,
            size: REACH,
        }
    }
}

impl Space {
    pub fn kind(self) -> Kind {
        match self.open {
            open if open > 0.6 => Kind::Open,
            open if open > 0.15 => Kind::HalfOpen,
            _ => Kind::Confined,
        }
    }

    /// Lieu du jeu qui ressemble le plus, pour la queue des tirs.
    pub fn place(self) -> Place {
        match (self.kind(), self.size) {
            (Kind::Open, _) => Place::Outdoor,
            (Kind::HalfOpen, _) => Place::Urban,
            (Kind::Confined, size) if size < 2.5 => Place::Tight,
            (Kind::Confined, size) if size < 7.0 => Place::Indoor,
            (Kind::Confined, size) if size < 15.0 => Place::Large,
            _ => Place::Giant,
        }
    }

    /// Part du son que renvoie le lieu, de 0 à 1.
    pub fn echo(self) -> f32 {
        let closed = 1.0 - self.open;
        0.04 + 0.4 * closed * closed
    }

    /// Taille de la pièce pour la réverbération, de 0 à 1.
    pub fn room(self) -> f32 {
        let part = ((self.size - 2.0) / 18.0).clamp(0.0, 1.0);
        0.35 + 0.5 * part.sqrt()
    }
}

/// Direction `index` d'une sphère de Fibonacci, moitié basse repliée : le sol
/// est toujours là et n'apprend rien.
fn direction(index: usize) -> Vec3 {
    let height = (index as f32 + 0.5) / RAYS as f32;
    let turn = index as f32 * 2.399_963;
    let radius = (1.0 - height * height).sqrt();
    Vec3::new(turn.cos() * radius, height, turn.sin() * radius)
}

/// Mesure continue autour des oreilles.
#[derive(Debug)]
pub struct Probe {
    /// Distance de chaque rayon ; `None` : rien touché.
    hits: [Option<f32>; RAYS],
    next: usize,
}

impl Default for Probe {
    fn default() -> Self {
        Self {
            hits: [None; RAYS],
            next: 0,
        }
    }
}

impl Probe {
    /// Lance quelques rayons depuis `ears` et renvoie l'espace mesuré.
    pub fn step(&mut self, ears: Vec3, world: Option<&CollisionMesh>) -> Space {
        let Some(world) = world else {
            return Space::default();
        };
        for _ in 0..PER_STEP {
            let way = direction(self.next).to_array();
            let hit = world.raycast_past(ears.to_array(), way, REACH, flags::PLAYER_ONLY);
            self.hits[self.next] = hit.map(|hit| hit.distance);
            self.next = (self.next + 1) % RAYS;
        }
        let touched = self.hits.iter().flatten();
        let count = touched.clone().count();
        Space {
            open: 1.0 - count as f32 / RAYS as f32,
            size: if count == 0 {
                REACH
            } else {
                touched.sum::<f32>() / count as f32
            },
        }
    }
}

/// Part du son de `source` qui arrive aux oreilles, de 0 (derrière des murs) à
/// 1 (rien entre les deux). Cinq chemins : tout droit, et par le dessus ou les
/// côtés, comme le son contourne un obstacle.
pub fn heard(ears: Vec3, source: Vec3, world: Option<&CollisionMesh>) -> f32 {
    let Some(world) = world else {
        return 1.0;
    };
    let clear = |from: Vec3, to: Vec3| {
        let way = to - from;
        // La source est souvent posée sur une surface : on s'arrête avant.
        let length = way.length() - 0.1;
        length <= 0.0
            || world
                .raycast_past(from.to_array(), way.to_array(), length, flags::PLAYER_ONLY)
                .is_none()
    };
    if clear(ears, source) {
        return 1.0;
    }
    let side = (source - ears).cross(Vec3::Y).normalize_or(Vec3::X);
    let detours = [
        (Vec3::Y * 2.0, 0.6),
        (side * 1.5, 0.5),
        (side * -1.5, 0.5),
        (Vec3::Y * 4.0, 0.35),
    ];
    detours
        .into_iter()
        .filter(|(offset, _)| {
            let middle = (ears + source) * 0.5 + *offset;
            clear(ears, middle) && clear(middle, source)
        })
        .map(|(_, part)| part)
        .fold(0.12, f32::max)
}

/// Coupure du filtre qui étouffe un son, en Hz.
pub fn cutoff(heard: f32) -> f32 {
    // 20 480 Hz : aucun filtre. À travers un mur, il reste les graves.
    500.0 * (20_480.0f32 / 500.0).powf(heard.clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pavé vu de l'intérieur ou de l'extérieur : `faces` choisit lesquelles.
    fn walls(low: Vec3, high: Vec3, roof: bool) -> CollisionMesh {
        let corner = |i: usize| {
            [
                if i & 1 == 0 { low.x } else { high.x },
                if i & 2 == 0 { low.y } else { high.y },
                if i & 4 == 0 { low.z } else { high.z },
            ]
        };
        let mut quads = vec![
            [0, 1, 5, 4],
            [0, 1, 3, 2],
            [4, 5, 7, 6],
            [0, 2, 6, 4],
            [1, 3, 7, 5],
        ];
        if roof {
            quads.push([2, 3, 7, 6]);
        }
        let triangles = quads
            .into_iter()
            .flat_map(|[a, b, c, d]| [[a, b, c], [a, c, d]])
            .collect();
        CollisionMesh::new((0..8).map(corner).collect(), triangles)
    }

    fn measured(world: &CollisionMesh, ears: Vec3) -> Space {
        let mut probe = Probe::default();
        for _ in 0..RAYS / PER_STEP {
            probe.step(ears, Some(world));
        }
        probe.step(ears, Some(world))
    }

    #[test]
    fn a_room_a_yard_and_a_field_sound_different() {
        let ears = Vec3::Y * 1.5;
        let room = walls(Vec3::new(-3.0, 0.0, -3.0), Vec3::new(3.0, 3.0, 3.0), true);
        let yard = walls(Vec3::new(-5.0, 0.0, -5.0), Vec3::new(5.0, 6.0, 5.0), false);
        let (room, yard) = (measured(&room, ears), measured(&yard, ears));
        assert_eq!(room.kind(), Kind::Confined);
        assert_eq!(yard.kind(), Kind::HalfOpen);
        let field = Probe::default().step(ears, None);
        assert_eq!(field.kind(), Kind::Open);
        assert!(room.echo() > yard.echo() && yard.echo() > field.echo());
        assert!(room.size < yard.size);
    }

    #[test]
    fn a_wall_muffles_and_a_low_one_less() {
        let ears = Vec3::Y * 1.5;
        let source = Vec3::new(0.0, 1.5, 8.0);
        let wall = |height| {
            walls(
                Vec3::new(-30.0, 0.0, 4.0),
                Vec3::new(30.0, height, 4.2),
                true,
            )
        };
        assert_eq!(heard(ears, source, None), 1.0);
        let low = heard(ears, source, Some(&wall(2.0)));
        let high = heard(ears, source, Some(&wall(30.0)));
        assert!(high < low && low < 1.0, "{high} {low}");
        assert!(cutoff(1.0) > 20_000.0 && cutoff(high) < 1000.0);
    }
}
