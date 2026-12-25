// SPDX-License-Identifier: MIT
//! Visibilité du ciel : grille 3D de sondes lue par `model.slang`.
//!
//! Chaque sonde garde, sur les rayons de l'hémisphère du haut, la part de
//! rayons libres (`w`) et leur direction moyenne (`xyz`). Pour une surface de
//! normale `n`, un rayon `r` compte pour `(1 + n·r) / 2` : la part du ciel
//! reçue est alors `(w + n·xyz) / (1 + n.y / 2)`, exacte avec ces quatre
//! nombres, et vaut 1 en terrain dégagé quelle que soit `n`.

use std::sync::Arc;

use bevy::prelude::*;
use bevy::render::RenderApp;
use bevy::render::extract_resource::ExtractResource;

/// Grille des sondes de la carte affichée.
#[derive(Clone, Debug, PartialEq)]
pub struct SkyGrid {
    /// Position de la première sonde.
    pub origin: Vec3,
    /// Écart entre deux sondes, en mètres.
    pub cell: f32,
    pub size: UVec3,
    /// Texels RGBA8 : direction (−1..1 ramené à 0..1) et part libre.
    pub texels: Vec<[u8; 4]>,
}

impl SkyGrid {
    /// `values` : direction moyenne (`xyz`) et part (`w`) des rayons libres,
    /// X d'abord, puis Y, puis Z.
    pub fn new(
        origin: Vec3,
        cell: f32,
        size: UVec3,
        values: impl IntoIterator<Item = Vec4>,
    ) -> Self {
        let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let texels: Vec<_> = values
            .into_iter()
            .map(|v| {
                [v.x, v.y, v.z]
                    .map(|c| byte(c * 0.5 + 0.5))
                    .into_iter()
                    .chain([byte(v.w)])
                    .collect::<Vec<_>>()
                    .try_into()
                    .expect("quatre canaux")
            })
            .collect();
        assert_eq!(texels.len(), size.element_product() as usize);
        Self {
            origin,
            cell,
            size,
            texels,
        }
    }

    /// Part du ciel reçue en `point` par une surface de normale `normal` :
    /// même calcul que le shader, sans le recul le long de la normale.
    pub fn openness(&self, point: Vec3, normal: Vec3) -> f32 {
        let last = (self.size - 1).as_vec3();
        let place = ((point - self.origin) / self.cell).clamp(Vec3::ZERO, last);
        let (base, part) = (place.floor(), place.fract());
        let mut sum = Vec4::ZERO;
        for corner in 0..8u32 {
            let step = UVec3::new(corner & 1, corner >> 1 & 1, corner >> 2);
            let [x, y, z] = (base.as_uvec3() + step).min(self.size - 1).to_array();
            let near = Vec3::select(step.cmpeq(UVec3::ONE), part, 1.0 - part);
            let index = x + self.size.x * (y + self.size.y * z);
            let texel = self.texels[index as usize].map(|b| f32::from(b) / 255.0);
            sum += Vec4::from(texel) * near.element_product();
        }
        let toward = sum.truncate() * 2.0 - 1.0;
        ((sum.w + normal.dot(toward)) / (1.0 + 0.5 * normal.y)).clamp(0.0, 1.0)
    }
}

/// Sondes de la carte affichée, utilisées si
/// [`Lighting::sky`](crate::Lighting::sky) le demande.
#[derive(Resource, Clone, Debug, Default, ExtractResource)]
#[extract_app(RenderApp)]
pub struct SkyProbes {
    pub grid: Option<Arc<SkyGrid>>,
    /// Décalage vertical de la carte.
    pub offset: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_ground_sees_the_whole_sky() {
        let open = Vec4::new(0.0, 0.5, 0.0, 1.0);
        let grid = SkyGrid::new(Vec3::ZERO, 2.0, UVec3::splat(2), vec![open; 8]);
        for normal in [Vec3::Y, Vec3::X, Vec3::NEG_Y, Vec3::ONE.normalize()] {
            let seen = grid.openness(Vec3::new(0.3, 1.7, 5.0), normal);
            assert!((seen - 1.0).abs() < 0.02, "{normal} : {seen}");
        }
    }
}
