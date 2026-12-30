// SPDX-License-Identifier: MIT
//! Bombe collante : lancée en cloche, elle se colle au premier obstacle, décor
//! ou cible, puis explose un peu plus tard.
//!
//! Le vol ([`Bomb::fly`]) est le même pour celui qui juge et pour l'affichage.

use crate::collision::CollisionMesh;
use crate::combat::trace;
use crate::mover::WORLD_GRAVITY;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bomb {
    /// Vitesse au départ, en m/s.
    pub speed: f32,
    /// Part de [`WORLD_GRAVITY`] pendant le vol.
    pub gravity: f32,
    /// Rayon, en mètres : elle se colle aux cibles qu'elle frôle.
    pub size: f32,
    /// Secondes entre le moment où elle se colle et l'explosion.
    pub fuse: f32,
    /// Dégâts à la cible où elle se colle.
    pub stick: f32,
    /// Dégâts de l'explosion, au centre et au bord.
    pub blast: [f32; 2],
    /// Rayons de l'explosion, en mètres : jusqu'au premier, dégâts du centre ;
    /// au-delà du second, aucun.
    pub radii: [f32; 2],
}

/// Une bombe en l'air.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flight {
    pub position: [f32; 3],
    pub velocity: [f32; 3],
}

impl Bomb {
    /// Départ d'une bombe dans la direction `direction` (normalisée).
    pub fn thrown(&self, from: [f32; 3], direction: [f32; 3]) -> Flight {
        Flight {
            position: from,
            velocity: direction.map(|d| d * self.speed),
        }
    }

    /// Un pas de vol. Contre le décor, la bombe s'y colle : renvoie la normale
    /// de la surface.
    pub fn fly(
        &self,
        flight: &mut Flight,
        dt: f32,
        world: Option<&CollisionMesh>,
    ) -> Option<[f32; 3]> {
        flight.velocity[1] -= WORLD_GRAVITY * self.gravity * dt;
        let speed = flight.velocity.iter().map(|v| v * v).sum::<f32>().sqrt();
        if speed < 1e-6 {
            return None;
        }
        let direction = flight.velocity.map(|v| v / speed);
        let hit = trace(flight.position, direction, speed * dt, world, []);
        flight.position = hit.point;
        (hit.normal != [0.0; 3]).then_some(hit.normal)
    }

    /// Dégâts de l'explosion à cette distance ; `None` : trop loin.
    pub fn damage_at(&self, distance: f32) -> Option<f32> {
        let ([near, far], [center, edge]) = (self.radii, self.blast);
        if distance > far {
            return None;
        }
        let part = ((distance - near) / (far - near).max(1e-3)).clamp(0.0, 1.0);
        Some(center + (edge - center) * part)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heroes::{TRACER, UltimateEffect};

    fn bomb() -> Bomb {
        let UltimateEffect::Bomb(bomb) = TRACER.ultimate.as_ref().unwrap().effect;
        bomb
    }

    #[test]
    fn it_flies_in_an_arc_and_sticks_to_the_floor() {
        let bomb = bomb();
        let mut flight = bomb.thrown([0.0, 1.5, 0.0], [0.0, 0.0, 1.0]);
        let steps = (0..500).find(|_| bomb.fly(&mut flight, 0.016, None).is_some());
        let time = steps.unwrap() as f32 * 0.016;
        // Chute de 1,5 m, à 10 m/s² : un peu plus d'une demi-seconde.
        assert!((time - 0.55).abs() < 0.05, "{time}");
        assert!(flight.position[1].abs() < 1e-3);
        assert!((flight.position[2] - bomb.speed * 0.55).abs() < 0.7);
    }

    #[test]
    fn damage_drops_between_its_two_radii() {
        let bomb = bomb();
        let [center, edge] = bomb.blast;
        assert_eq!(bomb.damage_at(0.0), Some(center));
        assert_eq!(bomb.damage_at(bomb.radii[0]), Some(center));
        assert_eq!(bomb.damage_at(bomb.radii[1]), Some(edge));
        assert_eq!(bomb.damage_at(bomb.radii[1] + 0.01), None);
    }
}
