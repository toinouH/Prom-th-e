// SPDX-License-Identifier: MIT
//! Éclairage de la passe des modèles : réglages du joueur, lumières de la
//! carte, soleil et carte d'ombre.
//!
//! Ce qui vient du jeu : les lumières placées (position, couleur et
//! intensité dans des unités inconnues, cône, texture de projection) et
//! l'occlusion ambiante des matériaux. Ce qui ne vient pas du jeu, faute de
//! données dans l'export : le soleil (direction et couleur), l'ambiance,
//! l'échelle des lumières et leur portée. Ces valeurs sont choisies à l'œil
//! et réglables en jeu.

use std::sync::Arc;

use bevy::math::{Mat4, Quat, Vec3};
use bevy::prelude::*;
use bevy::render::RenderApp;
use bevy::render::extract_resource::ExtractResource;
use client_assets::texture::TextureData;
use glam::camera::rh::{proj::directx::orthographic, view::look_at_mat4};

/// Lumières transmises au shader à chaque image, au plus (`MAX_LIGHTS` de
/// `model.slang`).
pub const MAX_LIGHTS: usize = 32;

/// Seuil sous lequel une lumière ne compte plus : sa portée est la distance
/// où couleur × intensité / distance² tombe à cette valeur. Choisi à l'œil.
pub const LIGHT_THRESHOLD: f32 = 0.02;

/// Portée d'une lumière, en mètres, bornée.
pub const MIN_RANGE: f32 = 1.0;
pub const MAX_RANGE: f32 = 60.0;

/// Demi-côté des zones d'ombre du soleil, en mètres, de la plus proche à la
/// plus large. Chacune a la même définition : l'ombre est fine près de la
/// vue, plus grossière au loin, et présente partout. Une zone unique
/// s'arrêtait à 40 m, et le reste de la carte paraissait en plein soleil.
pub const SHADOW_EXTENTS: [f32; 4] = [30.0, 90.0, 270.0, 810.0];

/// Demi-profondeur d'une zone le long du soleil, en mètres : la zone vue de
/// biais, plus ce qui peut l'ombrager.
fn shadow_depth(extent: f32) -> f32 {
    150.0 + 2.0 * extent
}

/// Une lumière placée dans la carte.
#[derive(Clone, Debug)]
pub struct MapLight {
    pub position: Vec3,
    pub rotation: Quat,
    /// Couleur × intensité du jeu (unités inconnues, voir
    /// [`Lighting::light_scale`]).
    pub radiance: [f32; 3],
    /// Demi-angle du cône, en radians ; `None` : ponctuelle.
    pub cone: Option<f32>,
    /// Lumière « frustum » du jeu (projetée).
    pub projected: bool,
    /// Texture de projection (lue dans le cône seulement).
    pub projection: Option<Arc<TextureData>>,
}

impl MapLight {
    /// Sens d'éclairage d'une lumière à cône : -Z de sa rotation (convention
    /// glTF ; celle du jeu n'est pas connue).
    pub fn forward(&self) -> Vec3 {
        self.rotation * Vec3::NEG_Z
    }

    /// Haut de la texture de projection : +Y de sa rotation.
    pub fn up(&self) -> Vec3 {
        self.rotation * Vec3::Y
    }

    /// Portée (m) pour une échelle donnée : là où la lumière tombe sous
    /// [`LIGHT_THRESHOLD`].
    pub fn range(&self, scale: f32) -> f32 {
        let brightest = self.radiance.iter().copied().fold(0.0, f32::max) * scale;
        (brightest / LIGHT_THRESHOLD)
            .max(0.0)
            .sqrt()
            .clamp(MIN_RANGE, MAX_RANGE)
    }
}

/// Niveau d'éclairage, comme dans les options du jeu. Les niveaux du jeu ne
/// sont pas documentés : ceux-ci sont propres à Prométhée.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LightingLevel {
    /// Soleil et ambiance seulement.
    Low,
    /// + les lumières ponctuelles de la carte, les 8 plus utiles à la vue.
    #[default]
    Medium,
    /// + les lumières projetées (« frustum ») et leurs textures, 16 au plus.
    High,
    /// Comme élevé, 32 lumières au plus.
    Ultra,
}

impl LightingLevel {
    pub const ALL: [Self; 4] = [Self::Low, Self::Medium, Self::High, Self::Ultra];

    /// Lumières de la carte transmises à chaque image.
    pub fn max_lights(self) -> usize {
        match self {
            Self::Low => 0,
            Self::Medium => 8,
            Self::High => 16,
            Self::Ultra => MAX_LIGHTS,
        }
    }

    /// Les lumières projetées (« frustum ») sont-elles gardées ?
    pub fn projected_lights(self) -> bool {
        self >= Self::High
    }

    /// Niveau suivant (le dernier revient au premier).
    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|l| *l == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "basse",
            Self::Medium => "moyenne",
            Self::High => "élevée",
            Self::Ultra => "ultra",
        }
    }
}

/// Qualité des ombres du soleil : taille de la carte d'ombre.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShadowQuality {
    #[default]
    Off,
    Low,
    Medium,
    High,
}

impl ShadowQuality {
    pub const ALL: [Self; 4] = [Self::Off, Self::Low, Self::Medium, Self::High];

    /// Côté d'une zone d'ombre en texels (la carte en tient 2 × 2) ; `None` : pas d'ombre.
    pub fn resolution(self) -> Option<u32> {
        match self {
            Self::Off => None,
            Self::Low => Some(1024),
            Self::Medium => Some(2048),
            Self::High => Some(4096),
        }
    }

    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|q| *q == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "désactivées",
            Self::Low => "basses",
            Self::Medium => "moyennes",
            Self::High => "élevées",
        }
    }
}

/// Soleil : direction fixe dans le monde, en degrés.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sun {
    /// Azimut : 0 = vers +Z, 90 = vers +X.
    pub azimuth: f32,
    /// Hauteur au-dessus de l'horizon.
    pub elevation: f32,
}

impl Sun {
    /// Direction vers le soleil (normalisée).
    pub fn direction(&self) -> Vec3 {
        let (azimuth, elevation) = (self.azimuth.to_radians(), self.elevation.to_radians());
        Vec3::new(
            azimuth.sin() * elevation.cos(),
            elevation.sin(),
            azimuth.cos() * elevation.cos(),
        )
        .normalize_or(Vec3::Y)
    }
}

/// Réglages d'éclairage, choisis par le joueur ou réglés en jeu.
#[derive(Resource, Clone, Copy, Debug, PartialEq, ExtractResource)]
#[extract_app(RenderApp)]
pub struct Lighting {
    /// Occlusion ambiante des matériaux.
    pub occlusion: bool,
    pub level: LightingLevel,
    /// Facteur appliqué à couleur × intensité des lumières de la carte
    /// (unités du jeu inconnues). Choisi à l'œil.
    pub light_scale: f32,
    /// Soleil fixe ; `None` : lumière liée à la caméra (visionneuse,
    /// tests), sans ombre.
    pub sun: Option<Sun>,
    pub shadows: ShadowQuality,
}

impl Default for Lighting {
    fn default() -> Self {
        Self {
            occlusion: true,
            level: LightingLevel::default(),
            light_scale: 1.0,
            sun: None,
            shadows: ShadowQuality::Off,
        }
    }
}

/// Couleur du soleil (linéaire) et intensité de l'ambiance, choisies à
/// l'œil (celles d'avant l'éclairage de la carte).
pub const SUN_COLOR: [f32; 3] = [0.85, 0.82, 0.78];
pub const AMBIENT: f32 = 0.35;

/// Lumières à transmettre au shader pour une vue : celles dont la sphère de
/// portée touche le cône de vision, de la plus utile à la moins utile
/// (éclat / distance² à l'œil, la distance comptée depuis le bord de leur
/// portée), au plus `level.max_lights()`. Le second nombre est leur poids :
/// les dernières retenues s'effacent en approchant du score de la première
/// écartée, pour ne pas s'allumer ou s'éteindre d'un coup.
pub fn select_lights(
    lights: &[MapLight],
    lighting: &Lighting,
    eye: Vec3,
    sees: impl Fn(Vec3, f32) -> bool,
) -> Vec<(usize, f32)> {
    let max = lighting.level.max_lights();
    if max == 0 {
        return Vec::new();
    }
    let mut scored: Vec<(f32, usize)> = lights
        .iter()
        .enumerate()
        .filter(|(_, light)| !light.projected || lighting.level.projected_lights())
        .filter_map(|(i, light)| {
            let range = light.range(lighting.light_scale);
            if !sees(light.position, range) {
                return None;
            }
            let brightest = light.radiance.iter().copied().fold(0.0, f32::max);
            let gap = (light.position.distance(eye) - range).max(1.0);
            Some((brightest / (gap * gap), i))
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let cut = scored.get(max).map_or(0.0, |(score, _)| *score);
    scored
        .into_iter()
        .take(max)
        .map(|(score, i)| {
            let weight = if cut > 0.0 {
                ((score / cut - 1.0) / 0.5).clamp(0.0, 1.0)
            } else {
                1.0
            };
            (i, weight)
        })
        .collect()
}

/// Vue-projection orthographique du soleil, centrée sur `focus` : un carré
/// de `2 × extent` de côté, profondeur 0 (côté soleil) à 1. Le
/// centre est aligné sur la grille des texels : l'ombre ne scintille pas
/// quand la caméra bouge.
pub fn shadow_view_projection(focus: Vec3, toward_sun: Vec3, extent: f32, resolution: u32) -> Mat4 {
    let toward_sun = toward_sun.normalize_or(Vec3::Y);
    let up = if toward_sun.y.abs() > 0.99 {
        Vec3::Z
    } else {
        Vec3::Y
    };
    let view = look_at_mat4(Vec3::ZERO, -toward_sun, up);
    let depth = shadow_depth(extent);
    let texel = 2.0 * extent / resolution.max(1) as f32;
    let local = view.transform_point3(focus);
    let snapped = Vec3::new(
        (local.x / texel).round() * texel,
        (local.y / texel).round() * texel,
        local.z,
    );
    let projection = orthographic(
        snapped.x - extent,
        snapped.x + extent,
        snapped.y - extent,
        snapped.y + extent,
        -snapped.z - depth,
        -snapped.z + depth,
    );
    projection * view
}

/// Vrai si la sphère (centre, rayon) touche la zone de la carte d'ombre.
pub fn in_shadow_box(view_projection: &Mat4, extent: f32, center: Vec3, radius: f32) -> bool {
    let p = view_projection.project_point3(center);
    // En unités normalisées : rayon ramené à l'échelle de la zone.
    let r = radius / extent;
    let rz = radius / (2.0 * shadow_depth(extent));
    p.x.abs() <= 1.0 + r && p.y.abs() <= 1.0 + r && p.z >= -rz && p.z <= 1.0 + rz
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light(x: f32, radiance: f32) -> MapLight {
        MapLight {
            position: Vec3::new(x, 0.0, 0.0),
            rotation: Quat::IDENTITY,
            radiance: [radiance; 3],
            cone: None,
            projected: false,
            projection: None,
        }
    }

    #[test]
    fn range_follows_brightness() {
        assert!((light(0.0, 2.0).range(1.0) - 10.0).abs() < 1e-4);
        assert_eq!(light(0.0, 0.0).range(1.0), MIN_RANGE);
        assert_eq!(light(0.0, 1e6).range(1.0), MAX_RANGE);
    }

    #[test]
    fn selection_prefers_near_bright_lights_and_respects_the_level() {
        let lights = vec![light(50.0, 2.0), light(3.0, 2.0), light(20.0, 2.0), {
            let mut projected = light(1.0, 5.0);
            projected.projected = true;
            projected
        }];
        let mut lighting = Lighting {
            level: LightingLevel::Medium,
            ..Lighting::default()
        };
        let picked =
            |lights: &[MapLight], lighting: &Lighting, eye, sees: &dyn Fn(Vec3, f32) -> bool| {
                select_lights(lights, lighting, eye, sees)
                    .into_iter()
                    .map(|(i, _)| i)
                    .collect::<Vec<_>>()
            };
        let all = |_: Vec3, _: f32| true;
        assert_eq!(picked(&lights, &lighting, Vec3::ZERO, &all), [1, 2, 0]);
        lighting.level = LightingLevel::High;
        assert_eq!(picked(&lights, &lighting, Vec3::ZERO, &all)[0], 3);
        lighting.level = LightingLevel::Low;
        assert!(picked(&lights, &lighting, Vec3::ZERO, &all).is_empty());
        // Hors de la vue : écartée.
        lighting.level = LightingLevel::Medium;
        let left_only = |p: Vec3, r: f32| p.x - r < 10.0;
        assert_eq!(picked(&lights, &lighting, Vec3::ZERO, &left_only), [1]);
    }

    /// Une lumière à la limite du nombre permis s'efface : son poids est
    /// proche de 0 quand la suivante, presque aussi utile, est écartée.
    #[test]
    fn lights_fade_at_the_selection_limit() {
        let lighting = Lighting {
            level: LightingLevel::Medium,
            ..Lighting::default()
        };
        let mut lights: Vec<_> = (0..7).map(|_| light(3.0, 2.0)).collect();
        lights.push(light(30.0, 2.0));
        let weights = |lights: &[MapLight]| -> Vec<f32> {
            select_lights(lights, &lighting, Vec3::ZERO, |_, _| true)
                .into_iter()
                .map(|(_, w)| w)
                .collect()
        };
        assert_eq!(weights(&lights), [1.0; 8], "aucune écartée");
        lights.push(light(30.1, 2.0));
        let faded = weights(&lights);
        assert_eq!(faded.len(), 8);
        assert!(faded[..7].iter().all(|w| *w == 1.0));
        assert!(faded[7] < 0.1, "{faded:?}");
    }

    #[test]
    fn shadow_box_covers_the_focus_and_its_surroundings() {
        let sun = Sun {
            azimuth: 30.0,
            elevation: 50.0,
        };
        let focus = Vec3::new(12.0, 1.0, -7.0);
        let matrix = shadow_view_projection(focus, sun.direction(), 40.0, 2048);
        let center = matrix.project_point3(focus);
        assert!(center.x.abs() < 0.01 && center.y.abs() < 0.01, "{center}");
        assert!((center.z - 0.5).abs() < 0.01, "{center}");
        // Plus près du soleil : profondeur plus petite.
        let higher = matrix.project_point3(focus + sun.direction() * 10.0);
        assert!(higher.z < center.z);
        assert!(in_shadow_box(&matrix, 40.0, focus + Vec3::X * 30.0, 1.0));
        assert!(!in_shadow_box(&matrix, 40.0, focus + Vec3::X * 200.0, 1.0));
    }

    #[test]
    fn sun_direction_points_up_and_turns_with_azimuth() {
        let noon = Sun {
            azimuth: 0.0,
            elevation: 90.0,
        };
        assert!(noon.direction().abs_diff_eq(Vec3::Y, 1e-5));
        let east = Sun {
            azimuth: 90.0,
            elevation: 0.0,
        };
        assert!(east.direction().abs_diff_eq(Vec3::X, 1e-5));
    }
}
