// SPDX-License-Identifier: MIT
//! Visionneuse de héros : affiche un modèle installé et tourne autour.
//!
//! Le modèle tourne lentement tout seul ; clic gauche maintenu pour le faire
//! tourner à la main (il reprend seul après un moment), molette pour zoomer.

use std::sync::Arc;

use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll, MouseScrollUnit};
use bevy::math::Vec3;
use bevy::prelude::*;
use client_assets::model::ModelMesh;
use client_render::ModelCamera;

/// Vitesse de la rotation automatique, en radians par seconde.
const AUTO_SPIN: f32 = 0.35;
/// Radians par pixel de déplacement de la souris.
const DRAG_SPEED: f32 = 0.008;
/// Délai avant la reprise de la rotation automatique, en secondes.
const AUTO_RESUME: f32 = 3.0;

pub struct ViewerPlugin {
    pub mesh: Arc<ModelMesh>,
}

impl Plugin for ViewerPlugin {
    fn build(&self, app: &mut App) {
        let (center, radius) = self.mesh.bounding_sphere();
        app.insert_resource(PreviewHero(self.mesh.clone()))
            .insert_resource(Orbit::new(Vec3::from(center), radius))
            .add_systems(Update, orbit);
    }
}

/// Héros de la visionneuse, affiché à l'origine (la scène est construite par
/// la simulation, avec les entités répliquées).
#[derive(Resource, Clone)]
pub struct PreviewHero(pub Arc<ModelMesh>);

/// Position de la caméra autour du modèle.
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub struct Orbit {
    pub center: Vec3,
    pub radius: f32,
    /// Angle autour de l'axe vertical ; 0 = de face (+Z).
    pub yaw: f32,
    /// Angle au-dessus de l'horizon.
    pub pitch: f32,
    /// Multiplicateur de la distance de cadrage (molette).
    pub zoom: f32,
    /// Secondes depuis la dernière manipulation à la souris.
    pub idle: f32,
}

impl Orbit {
    pub fn new(center: Vec3, radius: f32) -> Self {
        Self {
            center,
            radius,
            yaw: 0.0,
            pitch: 0.15,
            zoom: 1.0,
            idle: AUTO_RESUME,
        }
    }

    pub fn direction(&self) -> Vec3 {
        let (sin_yaw, cos_yaw) = self.yaw.sin_cos();
        let (sin_pitch, cos_pitch) = self.pitch.sin_cos();
        Vec3::new(sin_yaw * cos_pitch, sin_pitch, cos_yaw * cos_pitch)
    }

    pub fn camera(&self) -> ModelCamera {
        let mut camera = ModelCamera::framing(self.center, self.radius, self.direction());
        let offset = camera.eye - camera.target;
        camera.eye = camera.target + offset * self.zoom;
        let distance = offset.length() * self.zoom;
        camera.near = (distance - self.radius * 2.0).max(distance * 0.01);
        camera.far = distance + self.radius * 2.0;
        camera
    }

    /// Avance d'un pas : glisser (pixels), molette (crans) et durée écoulée.
    pub fn step(&mut self, drag: Option<Vec2>, scroll: f32, seconds: f32) {
        match drag {
            Some(delta) => {
                self.idle = 0.0;
                self.yaw -= delta.x * DRAG_SPEED;
                self.pitch = (self.pitch + delta.y * DRAG_SPEED).clamp(-1.4, 1.4);
            }
            None => {
                self.idle += seconds;
                if self.idle >= AUTO_RESUME {
                    self.yaw += AUTO_SPIN * seconds;
                }
            }
        }
        self.yaw %= std::f32::consts::TAU;
        if scroll != 0.0 {
            self.zoom = (self.zoom * 0.9f32.powf(scroll)).clamp(0.2, 5.0);
        }
    }
}

fn orbit(
    time: Res<Time>,
    buttons: Res<ButtonInput<MouseButton>>,
    motion: Res<AccumulatedMouseMotion>,
    scroll: Res<AccumulatedMouseScroll>,
    mut orbit: ResMut<Orbit>,
    mut camera: ResMut<ModelCamera>,
) {
    let drag = buttons.pressed(MouseButton::Left).then_some(motion.delta);
    let notches = match scroll.unit {
        MouseScrollUnit::Line => scroll.delta.y,
        MouseScrollUnit::Pixel => scroll.delta.y / 40.0,
    };
    // Une frame très longue (fenêtre déplacée…) ne doit pas faire un tour complet.
    orbit.step(drag, notches, time.delta_secs().min(0.1));
    let next = orbit.camera();
    if *camera != next {
        *camera = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spins_alone_until_dragged_then_waits() {
        let mut orbit = Orbit::new(Vec3::ZERO, 1.0);
        orbit.step(None, 0.0, 1.0);
        assert!((orbit.yaw - AUTO_SPIN).abs() < 1e-6);
        orbit.step(Some(Vec2::new(-100.0, 0.0)), 0.0, 0.016);
        let after_drag = orbit.yaw;
        orbit.step(None, 0.0, 1.0);
        assert_eq!(
            orbit.yaw, after_drag,
            "pas de rotation juste après un glisser"
        );
        orbit.step(Some(Vec2::new(0.0, 10_000.0)), 0.0, 0.016);
        assert!(orbit.pitch <= 1.4, "ne passe pas par-dessus le pôle");
    }

    #[test]
    fn zoom_is_bounded_and_keeps_the_target() {
        let mut orbit = Orbit::new(Vec3::new(0.0, 0.9, 0.0), 1.0);
        let far = orbit.camera();
        orbit.step(None, 3.0, 0.0);
        let near = orbit.camera();
        assert!(near.eye.distance(near.target) < far.eye.distance(far.target));
        assert_eq!(near.target, far.target);
        orbit.step(None, 1_000.0, 0.0);
        assert!(orbit.zoom >= 0.2);
        // Toujours devant le plan proche : le modèle entier reste visible.
        let camera = orbit.camera();
        assert!(camera.near > 0.0 && camera.near < camera.eye.distance(camera.target));
    }
}
