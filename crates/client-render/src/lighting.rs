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

use std::collections::HashMap;
use std::sync::Arc;

use crate::lamps::{LampFrame, LampMaps};
use bevy::math::{Mat4, Quat, Vec3};
use bevy::prelude::*;
use bevy::render::RenderApp;
use bevy::render::extract_resource::ExtractResource;
use client_assets::texture::TextureData;
use glam::camera::rh::{proj::directx::orthographic, view::look_at_mat4};

/// Largeur de la texture des lumières, en texels (`LIGHT_DATA_WIDTH` de
/// `model.slang`).
pub const DATA_WIDTH: usize = 1024;
/// Côté minimal d'une case de la grille des lumières, en mètres.
const MIN_CELL: f32 = 2.0;
/// Cases par axe, au plus (la case grandit avec la carte).
const MAX_CELLS: f32 = 96.0;

/// Couches de projection au plus ; au-delà, le même nombre porte le numéro de
/// la carte d'ombre de la lampe (`LAYER_LIMIT` de `model.slang`).
const LAYER_LIMIT: f32 = 256.0;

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
pub const SHADOW_EXTENTS: [f32; 4] = [40.0, 120.0, 360.0, 1080.0];

/// Zones où les objets mobiles projettent une ombre : au-delà, leur ombre ne
/// ferait que quelques texels, et la zone serait redessinée à chaque pas.
pub const MOBILE_SHADOW_ZONES: usize = 2;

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

    /// Vrai si la lumière peut toucher la case `low`..`high`, à `range` au
    /// plus et dans son cône. Jamais faux à tort : la case est arrondie à la
    /// sphère qui la contient.
    pub(crate) fn reaches(&self, range: f32, low: Vec3, high: Vec3) -> bool {
        let nearest = self.position.clamp(low, high);
        if nearest.distance_squared(self.position) > range * range {
            return false;
        }
        let Some(half) = self.cone else {
            return true;
        };
        let (sin, cos) = clamp_cone(half).sin_cos();
        let toward = (low + high) * 0.5 - self.position;
        let radius = (high - low).length() * 0.5;
        let along = toward.dot(self.forward());
        let aside = (toward.length_squared() - along * along).max(0.0).sqrt();
        // Distance signée du centre au bord du cône.
        aside * cos - along * sin <= radius
    }

    /// Portée (m) pour une échelle donnée : là où la lumière tombe sous
    /// `threshold` ([`LightingLevel::threshold`]).
    pub fn range(&self, scale: f32, threshold: f32) -> f32 {
        let brightest = self.radiance.iter().copied().fold(0.0, f32::max) * scale;
        (brightest / threshold)
            .max(0.0)
            .sqrt()
            .clamp(MIN_RANGE, MAX_RANGE)
    }
}

/// Demi-angle accepté pour un cône (sa tangente et son cosinus servent).
pub(crate) fn clamp_cone(half: f32) -> f32 {
    half.clamp(1e-3, 1.5)
}

/// Reflets des surfaces brillantes et métalliques (textures de surface). Le
/// coût monte à chaque niveau ; à `Off`, les textures ne sont pas envoyées.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Reflections {
    #[default]
    Off,
    /// Soleil, ciel et sol.
    Simple,
    /// + les lumières de la carte.
    Medium,
    /// `Medium` avec la formule de Blinn-Phong au lieu de GGX : pour comparer
    /// leur coût et leur aspect.
    Blinn,
}

impl Reflections {
    /// Point d'entrée de `model.slang`.
    pub(crate) fn entry_point(self) -> &'static str {
        match self {
            Self::Off => "fragmentMain",
            Self::Simple => "fragmentSimple",
            Self::Medium => "fragmentMedium",
            Self::Blinn => "fragmentBlinn",
        }
    }
}

/// Niveau d'éclairage, comme dans les options du jeu. Les niveaux du jeu ne
/// sont pas documentés : ceux-ci sont propres à Prométhée.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LightingLevel {
    /// Soleil et ambiance seulement.
    Low,
    /// + toutes les lumières ponctuelles de la carte.
    #[default]
    Medium,
    /// + les lumières projetées (« frustum ») et leurs textures.
    High,
    /// Comme élevé, avec une portée doublée : fin des lumières plus douce.
    Ultra,
}

impl LightingLevel {
    pub const ALL: [Self; 4] = [Self::Low, Self::Medium, Self::High, Self::Ultra];

    /// Seuil de portée des lumières à ce niveau.
    pub fn threshold(self) -> f32 {
        if self == Self::Ultra {
            LIGHT_THRESHOLD / 4.0
        } else {
            LIGHT_THRESHOLD
        }
    }

    /// Une lumière est-elle affichée à ce niveau ?
    pub fn shows(self, light: &MapLight) -> bool {
        self > Self::Low && (!light.projected || self.projected_lights())
    }

    /// Les lumières projetées (« frustum ») sont-elles gardées ?
    pub fn projected_lights(self) -> bool {
        self >= Self::High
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
            Self::Medium => Some(
                std::env::var("OMBRE")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(2048),
            ),
            Self::High => Some(4096),
        }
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
    /// Relief des surfaces (textures de normales).
    pub relief: bool,
    /// Ambiance selon la part de ciel visible (voir [`crate::sky`]).
    pub sky: bool,
    /// Lampes de la carte cachées par la géométrie (voir [`crate::lamps`]).
    pub lamp_shadows: bool,
    pub reflections: Reflections,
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
            relief: true,
            sky: false,
            lamp_shadows: false,
            reflections: Reflections::Off,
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
/// Part de l'ambiance qui reste là où le ciel est entièrement caché : la
/// lumière renvoyée par les murs, qu'on ne calcule pas. Choisie à l'œil.
pub const INDOOR: f32 = 0.3;

/// Lumières de la carte rangées par cases du monde : chaque case liste toutes
/// les lumières dont la portée la touche. Un point est donc éclairé pareil où
/// que soit la caméra. (Choisir les lumières selon la vue, avec un nombre
/// limité, les allumait et les éteignait quand le joueur se déplaçait.)
#[derive(Clone, Debug, Default)]
pub struct LightGrid {
    /// Contenu de la texture `lightData` de `model.slang`.
    pub texels: Vec<[f32; 4]>,
    pub origin: Vec3,
    /// Côté d'une case, en mètres.
    pub cell: f32,
    /// Nombre de cases par axe.
    pub size: [usize; 3],
    /// Premier texel des cases ; 0 : aucune lumière.
    pub first_cell: usize,
    /// Lumières gardées, et le plus grand nombre dans une case.
    pub lights: usize,
    pub busiest: usize,
}

impl LightGrid {
    /// `layers` : couche de la texture de projection de chaque lumière.
    /// `shadows` : cartes d'ombre des lampes, dans le même ordre.
    pub fn build(
        lights: &[MapLight],
        layers: &[Option<u32>],
        shadows: Option<&LampMaps>,
        lighting: &Lighting,
    ) -> Self {
        let shadows = shadows.filter(|maps| maps.len() == lights.len());
        let scale = lighting.light_scale.max(0.0);
        let threshold = lighting.level.threshold();
        let kept: Vec<(usize, &MapLight, f32)> = lights
            .iter()
            .enumerate()
            .filter(|(_, light)| scale > 0.0 && lighting.level.shows(light))
            .map(|(i, light)| (i, light, light.range(scale, threshold)))
            .collect();
        if kept.is_empty() {
            return Self::default();
        }
        let mut texels = Vec::new();
        let (mut low, mut high) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        for (i, light, range) in &kept {
            low = low.min(light.position - *range);
            high = high.max(light.position + *range);
            let layer = layers
                .get(*i)
                .copied()
                .flatten()
                .filter(|_| light.cone.is_some());
            let [r, g, b] = light.radiance.map(|c| c * scale);
            let (forward, up) = match light.cone {
                Some(half) => {
                    let half = clamp_cone(half);
                    (
                        light.forward().extend(1.0 / half.tan()),
                        light.up().extend(half.cos()),
                    )
                }
                None => Default::default(),
            };
            texels.extend([
                light.position.extend(1.0 / (range * range)).to_array(),
                [
                    r,
                    g,
                    b,
                    layer.map_or(0.0, |l| l as f32 + 1.0)
                        + shadows.map_or(0.0, |_| (*i as f32 + 1.0) * LAYER_LIMIT),
                ],
                forward.to_array(),
                up.to_array(),
            ]);
        }
        let extent = high - low;
        let cell = (extent.max_element() / MAX_CELLS).max(MIN_CELL);
        let size = (extent / cell)
            .to_array()
            .map(|n| (n.ceil() as usize).max(1));
        let first_cell = texels.len();
        let cells = size[0] * size[1] * size[2];
        texels.resize(first_cell + cells, [0.0; 4]);
        // Chaque lumière ne visite que les cases de sa boîte.
        let mut lists: Vec<Vec<u16>> = vec![Vec::new(); cells];
        for (slot, (i, light, range)) in kept.iter().enumerate() {
            let frame = LampFrame::new(light);
            let limit = |p: Vec3| ((p - low) / cell).floor().max(Vec3::ZERO).to_array();
            let (from, to) = (
                limit(light.position - *range),
                limit(light.position + *range),
            );
            let [x, y, z] = [0, 1, 2].map(|a| from[a] as usize..=(to[a] as usize).min(size[a] - 1));
            for z in z {
                for y in y.clone() {
                    for x in x.clone() {
                        let corner = low + Vec3::new(x as f32, y as f32, z as f32) * cell;
                        if light.reaches(*range, corner, corner + cell)
                            && shadows
                                .is_none_or(|maps| maps.reaches(*i, &frame, corner, corner + cell))
                        {
                            lists[x + size[0] * (y + size[1] * z)].push(slot as u16);
                        }
                    }
                }
            }
        }
        // Cases voisines aux mêmes lumières : une seule liste.
        let mut known: HashMap<Vec<u16>, usize> = HashMap::new();
        let mut busiest = 0;
        for (index, list) in lists.into_iter().enumerate() {
            if list.is_empty() {
                continue;
            }
            busiest = busiest.max(list.len());
            let count = list.len();
            let start = *known.entry(list).or_insert_with_key(|list| {
                let start = texels.len();
                for four in list.chunks(4) {
                    let mut texel = [0.0; 4];
                    for (value, slot) in texel.iter_mut().zip(four) {
                        *value = f32::from(*slot);
                    }
                    texels.push(texel);
                }
                start
            });
            texels[first_cell + index] = [start as f32, count as f32, 0.0, 0.0];
        }
        Self {
            texels,
            origin: low,
            cell,
            size,
            first_cell,
            lights: kept.len(),
            busiest,
        }
    }

    /// Numéros des lumières de la case d'un point (parmi celles gardées).
    #[cfg(test)]
    fn at(&self, point: Vec3) -> Vec<usize> {
        let place = ((point - self.origin) / self.cell).floor().to_array();
        if (0..3).any(|a| place[a] < 0.0 || place[a] >= self.size[a] as f32) {
            return Vec::new();
        }
        let [x, y, z] = place.map(|n| n as usize);
        let cell = self.texels[self.first_cell + x + self.size[0] * (y + self.size[1] * z)];
        (0..cell[1] as usize)
            .map(|i| self.texels[cell[0] as usize + i / 4][i % 4] as usize)
            .collect()
    }
}

/// Vue-projection orthographique du soleil, centrée sur `focus` : un carré
/// de `2 × extent` de côté, profondeur 0 (côté soleil) à 1. Le
/// centre avance par pas d'un huitième de zone, multiples d'un texel :
/// l'ombre ne scintille pas quand la caméra bouge, et la zone n'est
/// redessinée que lorsqu'un pas est franchi.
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
    let step = (extent / 8.0 / texel).round().max(1.0) * texel;
    let snapped = (local / step).round() * step;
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

/// Vrai si la sphère (centre, rayon) peut ombrer la zone de la carte
/// d'ombre : elle la touche, ou se trouve entre elle et le soleil.
pub fn in_shadow_box(view_projection: &Mat4, extent: f32, center: Vec3, radius: f32) -> bool {
    let p = view_projection.project_point3(center);
    // En unités normalisées : rayon ramené à l'échelle de la zone.
    let r = radius / extent;
    let rz = radius / (2.0 * shadow_depth(extent));
    p.x.abs() <= 1.0 + r && p.y.abs() <= 1.0 + r && p.z <= 1.0 + rz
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
        assert!((light(0.0, 2.0).range(1.0, LIGHT_THRESHOLD) - 10.0).abs() < 1e-4);
        assert_eq!(light(0.0, 0.0).range(1.0, LIGHT_THRESHOLD), MIN_RANGE);
        assert_eq!(light(0.0, 1e6).range(1.0, LIGHT_THRESHOLD), MAX_RANGE);
    }

    /// Partout où une lumière éclaire, sa case la contient ; aucune n'est
    /// écartée parce que d'autres sont plus proches ou plus fortes.
    #[test]
    fn grid_lists_every_light_that_reaches_a_point() {
        let lights: Vec<_> = (0..60)
            .map(|i| light((i * 37 % 60) as f32, 3.0 + (i % 7) as f32))
            .collect();
        let lighting = Lighting {
            level: LightingLevel::Medium,
            ..Lighting::default()
        };
        let grid = LightGrid::build(&lights, &[], None, &lighting);
        assert_eq!(grid.lights, 60);
        assert!(grid.busiest > 32, "{}", grid.busiest);
        for step in 0..400 {
            let point = Vec3::new(step as f32 * 0.31, (step % 9) as f32 - 4.0, 1.3);
            let listed = grid.at(point);
            for (i, light) in lights.iter().enumerate() {
                if light.position.distance(point) < light.range(1.0, LIGHT_THRESHOLD) {
                    assert!(listed.contains(&i), "lumière {i} absente à {point}");
                }
            }
        }
    }

    /// Un cône n'est rangé que dans les cases qu'il peut éclairer, mais dans
    /// toutes celles-là.
    #[test]
    fn grid_follows_the_cone() {
        for half in [0.05, 0.6, 1.4] {
            let mut spot = light(0.0, 8.0);
            spot.cone = Some(half);
            spot.rotation = Quat::from_euler(EulerRot::XYZ, 0.7, 0.4, 0.0);
            let grid =
                LightGrid::build(std::slice::from_ref(&spot), &[], None, &Lighting::default());
            let range = spot.range(1.0, LIGHT_THRESHOLD);
            let mut skipped = 0;
            for i in 0..20_000 {
                let r = |k: usize| ((i * k) % 1009) as f32 / 504.5 - 1.0;
                let point = Vec3::new(r(17), r(131), r(577)) * range;
                let lit =
                    point.length() < range && point.normalize().dot(spot.forward()) > half.cos();
                let listed = !grid.at(point).is_empty();
                assert!(listed || !lit, "{point} éclairé mais absent");
                skipped += usize::from(!listed);
            }
            assert!(skipped > 5_000, "{half} : {skipped}");
        }
    }

    #[test]
    fn grid_respects_the_level() {
        let mut projected = light(1.0, 5.0);
        projected.projected = true;
        let lights = [light(0.0, 2.0), projected];
        let kept = |level| {
            let lighting = Lighting {
                level,
                ..Lighting::default()
            };
            LightGrid::build(&lights, &[], None, &lighting).lights
        };
        assert_eq!(LightingLevel::ALL.map(kept), [0, 1, 2, 2]);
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
        // Un demi-pas au plus : 1/16 de la zone.
        assert!(center.x.abs() < 0.07 && center.y.abs() < 0.07, "{center}");
        assert!((center.z - 0.5).abs() < 0.02, "{center}");
        // Plus près du soleil : profondeur plus petite.
        let higher = matrix.project_point3(focus + sun.direction() * 10.0);
        assert!(higher.z < center.z);
        assert!(in_shadow_box(&matrix, 40.0, focus + Vec3::X * 30.0, 1.0));
        assert!(!in_shadow_box(&matrix, 40.0, focus + Vec3::X * 200.0, 1.0));
        // Très haut vers le soleil : ombre la zone ; loin sous elle, non.
        let toward = sun.direction() * 5000.0;
        assert!(in_shadow_box(&matrix, 40.0, focus + toward, 1.0));
        assert!(!in_shadow_box(&matrix, 40.0, focus - toward, 1.0));
    }

    /// Un petit déplacement garde la même zone ; un grand la change.
    #[test]
    fn shadow_box_moves_by_steps() {
        let up = Vec3::new(0.3, 0.8, 0.2);
        let at = |x: f32| shadow_view_projection(Vec3::new(x, 0.0, 0.0), up, 40.0, 1024);
        let changes = (0..400)
            .filter(|i| at(*i as f32 * 0.1) != at((*i + 1) as f32 * 0.1))
            .count();
        assert!(
            (4..=24).contains(&changes),
            "{changes} changements sur 40 m"
        );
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
