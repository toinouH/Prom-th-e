// SPDX-License-Identifier: MIT
//! Textures des tirs d'un héros et son projectile, quand son paquet les a.
//!
//! DataTool n'exporte pas l'assemblage des effets (issue #5) : taille et durée
//! sont réglées ici, à l'œil. Sans ces fichiers, `combat` montre des formes
//! simples.

use std::collections::HashMap;
use std::sync::Arc;

use bevy::prelude::*;
use client_assets::model::{MeshPart, ModelMesh, Vertex};
use client_assets::texture::TextureData;
use client_render::{ModelInstance, PartMaterial, Shown};

use crate::fx::AbilityFx;
use crate::gear::Gear;
use crate::sim::material;

/// Niveaux de luminosité d'une image qui s'éteint.
const STEPS: usize = 6;

/// Images lues dans le paquet (`effects/<nom>.dds`).
pub const BULLET: &str = "bullet";
pub const FLASH: &str = "flash";
pub const SPRITES: [&str; 2] = [BULLET, FLASH];

#[derive(Debug, Default)]
pub struct Effects {
    /// Pour chaque image, un matériau par luminosité, de la plus vive à la
    /// plus sombre.
    sprites: HashMap<&'static str, Vec<Arc<[PartMaterial]>>>,
    quad: Arc<ModelMesh>,
    pub rocket: Option<Arc<Gear>>,
    pub abilities: Option<AbilityFx>,
}

impl Effects {
    /// `None` : le paquet n'a aucun effet.
    pub fn new(
        textures: Vec<(&'static str, TextureData)>,
        rocket: Option<Arc<Gear>>,
        abilities: Option<AbilityFx>,
    ) -> Option<Self> {
        if textures.is_empty() && rocket.is_none() && abilities.is_none() {
            return None;
        }
        let sprites = textures.into_iter().map(|(name, texture)| {
            let texture = Arc::new(texture);
            let step = |step: usize| {
                Arc::from([PartMaterial {
                    color: [1.0 - step as f32 / STEPS as f32; 3],
                    additive: true,
                    ..material(Some(texture.clone()))
                }])
            };
            (name, (0..STEPS).map(step).collect())
        });
        Some(Self {
            sprites: sprites.collect(),
            quad: Arc::new(quad()),
            rocket,
            abilities,
        })
    }

    /// Image `name` posée en `place`, de luminosité `light` (0 à 1).
    fn sprite(&self, name: &str, light: f32, place: Mat4) -> Option<ModelInstance> {
        let step = ((1.0 - light.clamp(0.0, 1.0)) * STEPS as f32) as usize;
        Some(ModelInstance {
            shown: Shown::Everywhere,
            pose: None,
            mesh: self.quad.clone(),
            transform: place,
            materials: Some(self.sprites.get(name)?.get(step.min(STEPS - 1))?.clone()),
        })
    }

    /// Balle de `tail` à `head`, vue depuis `eye`.
    pub fn bullet(&self, eye: Vec3, tail: Vec3, head: Vec3, width: f32) -> Option<ModelInstance> {
        self.sprite(BULLET, 1.0, streak(eye, tail, head, width)?)
    }

    /// Éclair au canon : une image face à `eye`, tournée de `roll`.
    pub fn flash(
        &self,
        eye: Vec3,
        at: Vec3,
        (size, roll): (f32, f32),
        light: f32,
    ) -> Option<ModelInstance> {
        let toward = (eye - at).try_normalize()?;
        let turn = Quat::from_rotation_arc(Vec3::Z, toward) * Quat::from_rotation_z(roll);
        let place = Mat4::from_scale_rotation_translation(Vec3::splat(size), turn, at);
        self.sprite(FLASH, light, place)
    }
}

/// Place d'une image allongée entre deux points (bas de l'image vers `head`),
/// tournée autour de son axe vers `eye`. `None` : vue exactement dans l'axe.
fn streak(eye: Vec3, tail: Vec3, head: Vec3, width: f32) -> Option<Mat4> {
    let up = tail - head;
    let middle = (tail + head) * 0.5;
    let right = up.cross(eye - middle).try_normalize()?;
    let facing = right.cross(up).try_normalize()?;
    let columns = [right * width, up, facing];
    let [x, y, z] = columns.map(|axis| axis.extend(0.0));
    Some(Mat4::from_cols(x, y, z, middle.extend(1.0)))
}

/// Carré de côté 1, face vers +Z.
fn quad() -> ModelMesh {
    let corners = [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)];
    let vertices = corners.map(|(x, y)| Vertex {
        position: [x, y, 0.0],
        normal: [0.0, 0.0, 1.0],
        color: [1.0; 3],
        uv: [x + 0.5, 0.5 - y],
        weight: 1.0,
        uv1: [0.0; 2],
        tangent: [0; 4],
    });
    ModelMesh {
        vertices: vertices.into(),
        indices: vec![0, 1, 2, 0, 2, 3],
        parts: vec![MeshPart {
            first_index: 0,
            index_count: 6,
        }],
        bounds: [[-0.5, -0.5, 0.0], [0.5, 0.5, 0.0]],
        ..default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bullet_points_forward_and_faces_the_eye() {
        let (tail, head) = (Vec3::ZERO, Vec3::Z * 4.0);
        let eye = Vec3::new(0.0, 3.0, 2.0);
        let place = streak(eye, tail, head, 0.1).unwrap();
        let bottom = place.transform_point3(Vec3::Y * -0.5);
        assert!(bottom.distance(head) < 1e-5, "{bottom}");
        assert!(place.transform_vector3(Vec3::Z).normalize().y > 0.99);
        assert!((place.transform_vector3(Vec3::X).length() - 0.1).abs() < 1e-5);
        // Vue dans l'axe : rien à montrer.
        assert!(streak(Vec3::Z * -5.0, tail, head, 0.1).is_none());
    }
}
