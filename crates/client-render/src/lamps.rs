// SPDX-License-Identifier: MIT
//! Ombres des lampes de la carte : pour chaque lampe, une petite carte des
//! distances au premier obstacle, dans toutes les directions.
//!
//! Elle sert deux fois : `model.slang` y lit si un point est caché de la
//! lampe, et [`LightGrid`](crate::lighting::LightGrid) retire la lampe des
//! cases qu'elle n'atteint pas. La géométrie de la carte ne bouge pas : ces
//! cartes sont calculées une fois. Les objets mobiles n'y sont pas.
//!
//! Une lampe à cône étroit range ses directions par projection (toute la
//! finesse dans le cône) ; les autres dépliées sur un octaèdre.

use std::sync::Arc;

use bevy::prelude::*;
use bevy::render::RenderApp;
use bevy::render::extract_resource::ExtractResource;
use half::f16;

use crate::lighting::{MapLight, clamp_cone};

/// Côté d'une carte de lampe, en texels (`LAMP_SIDE` de `model.slang`).
pub const SIDE: usize = 128;
/// Texels ajoutés autour de chaque carte dans la texture (`LAMP_BORDER`) : le
/// shader y trouve les voisins de ceux du bord.
const BORDER: usize = 2;
/// Côté d'une carte dans la texture, bordure comprise.
pub const TILE: usize = SIDE + 2 * BORDER;
/// Cartes par rangée de la texture (`LAMP_COLUMNS` de `model.slang`).
pub const COLUMNS: usize = 15;
/// Demi-angle au-delà duquel un cône est déplié comme une lampe ponctuelle
/// (60° ; `LAMP_WIDE` de `model.slang` est l'inverse de sa tangente).
const WIDE: f32 = std::f32::consts::FRAC_PI_3;
/// Tolérance de la comparaison, comme dans `model.slang` : fixe, plus un
/// texel vu de biais.
const SLACK: f32 = 0.06;
const SLACK_ANGLE: f32 = 0.03;
/// Inclinaison la plus forte prise en compte dans la tolérance.
const SLACK_FACING: f32 = 0.2;

/// Repère d'une carte de lampe.
#[derive(Clone, Copy, Debug)]
pub struct LampFrame {
    position: Vec3,
    /// Sens, droite, haut et 1 / tangente du demi-angle ; `None` : dépliée.
    cone: Option<(Vec3, Vec3, Vec3, f32)>,
}

impl LampFrame {
    pub fn new(light: &MapLight) -> Self {
        let cone = light.cone.map(clamp_cone).filter(|half| *half < WIDE);
        Self {
            position: light.position,
            cone: cone.map(|half| {
                let (forward, up) = (light.forward(), light.up());
                (forward, forward.cross(up), up, 1.0 / half.tan())
            }),
        }
    }

    /// Direction (normalisée) du centre d'un texel.
    pub fn direction(&self, x: usize, y: usize) -> Vec3 {
        let p = (Vec2::new(x as f32, y as f32) + 0.5) / SIDE as f32 * 2.0 - 1.0;
        match self.cone {
            Some((forward, right, up, narrow)) => {
                (forward + (right * p.x - up * p.y) / narrow).normalize()
            }
            None => unfold(p),
        }
    }

    /// Place dans la carte (0 à 1) des directions vers une boîte : un ou deux
    /// rectangles. `None` : trop près de la lampe, tout est possible.
    fn footprint(&self, low: Vec3, high: Vec3) -> Option<[Option<(Vec2, Vec2)>; 2]> {
        let center = (low + high) * 0.5 - self.position;
        let radius = (high - low).length() * 0.5;
        match self.cone {
            Some((forward, right, up, narrow)) => {
                let (mut from, mut to) = (Vec2::INFINITY, Vec2::NEG_INFINITY);
                for corner in 0..8 {
                    let pick = BVec3::new(corner & 1 > 0, corner & 2 > 0, corner & 4 > 0);
                    let v = Vec3::select(pick, high, low) - self.position;
                    let along = v.dot(forward);
                    if along <= 0.05 {
                        return None;
                    }
                    let p = Vec2::new(v.dot(right), -v.dot(up)) * (narrow / along);
                    from = from.min(p);
                    to = to.max(p);
                }
                let bounded = |p: Vec2| (p * 0.5 + 0.5).clamp(Vec2::ZERO, Vec2::ONE);
                Some([Some((bounded(from), bounded(to))), None])
            }
            None => {
                let distance = center.length();
                if distance <= radius * 1.2 {
                    return None;
                }
                let angle = (radius / distance).asin();
                let reach = angle * FOLD_SLOPE;
                let place = fold(center / distance);
                let (from, to) = (place - reach, place + reach);
                // Le dépliage se recolle le long de chaque bord, en miroir
                // autour de son milieu : ce qui dépasse revient de l'autre
                // côté. Dans un coin (vers le haut), on ne cherche pas.
                let (under, over) = (from.cmplt(Vec2::ZERO), to.cmpgt(Vec2::ONE));
                let beyond = match (under.x, over.x, under.y, over.y) {
                    (false, false, false, false) => None,
                    (true, false, false, false) => {
                        Some((Vec2::new(0.0, 1.0 - to.y), Vec2::new(-from.x, 1.0 - from.y)))
                    }
                    (false, true, false, false) => Some((
                        Vec2::new(2.0 - to.x, 1.0 - to.y),
                        Vec2::new(1.0, 1.0 - from.y),
                    )),
                    (false, false, true, false) => {
                        Some((Vec2::new(1.0 - to.x, 0.0), Vec2::new(1.0 - from.x, -from.y)))
                    }
                    (false, false, false, true) => Some((
                        Vec2::new(1.0 - to.x, 2.0 - to.y),
                        Vec2::new(1.0 - from.x, 1.0),
                    )),
                    _ => return None,
                };
                Some([Some((from.max(Vec2::ZERO), to.min(Vec2::ONE))), beyond])
            }
        }
    }
}

/// Place (0 à 1) d'une direction dans le dépliage de l'octaèdre : le bas au
/// centre, le haut dans les coins (les lampes éclairent surtout vers le bas).
fn fold(direction: Vec3) -> Vec2 {
    let d = direction / direction.abs().element_sum();
    let p = Vec2::new(d.x, d.z);
    let p = if d.y > 0.0 {
        let sign = |v: f32| if v < 0.0 { -1.0 } else { 1.0 };
        Vec2::new((1.0 - p.y.abs()) * sign(p.x), (1.0 - p.x.abs()) * sign(p.y))
    } else {
        p
    };
    p * 0.5 + 0.5
}

/// Déplacement au plus dans le dépliage pour un angle d'un radian (vérifié
/// par un test).
const FOLD_SLOPE: f32 = 0.9;

/// Inverse de [`fold`], de -1 à 1.
fn unfold(p: Vec2) -> Vec3 {
    let y = p.x.abs() + p.y.abs() - 1.0;
    let out = y.max(0.0);
    let pull = |v: f32| if v < 0.0 { v + out } else { v - out };
    Vec3::new(pull(p.x), y, pull(p.y)).normalize()
}

/// Cartes de toutes les lampes, dans l'ordre de celles de la scène.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LampMaps {
    /// `SIDE × SIDE` distances par lampe, en mètres.
    texels: Vec<f16>,
    /// Par lampe, réductions successives par le maximum (`SIDE / 2`, …, 1).
    far: Vec<Vec<Vec<f32>>>,
}

impl LampMaps {
    /// `texels` : `SIDE × SIDE` distances par lampe. `None` si le compte
    /// n'y est pas.
    pub fn new(texels: Vec<f16>) -> Option<Self> {
        if !texels.len().is_multiple_of(SIDE * SIDE) {
            return None;
        }
        let far = texels
            .as_chunks::<{ SIDE * SIDE }>()
            .0
            .iter()
            .map(|map| {
                let mut levels = Vec::new();
                let mut above: Vec<f32> = map.iter().map(|v| v.to_f32()).collect();
                let mut side = SIDE;
                while side > 1 {
                    let half = side / 2;
                    let level: Vec<f32> = (0..half * half)
                        .map(|i| {
                            let at = (i / half * side + i % half) * 2;
                            above[at]
                                .max(above[at + 1])
                                .max(above[at + side])
                                .max(above[at + side + 1])
                        })
                        .collect();
                    levels.push(level.clone());
                    above = level;
                    side = half;
                }
                levels
            })
            .collect();
        Some(Self { texels, far })
    }

    pub fn len(&self) -> usize {
        self.far.len()
    }

    pub fn is_empty(&self) -> bool {
        self.far.is_empty()
    }

    pub fn texels(&self) -> &[f16] {
        &self.texels
    }

    /// Faux si la boîte `low`..`high` est sûrement cachée de la lampe
    /// `index` ; dans le doute, vrai.
    pub fn reaches(&self, index: usize, frame: &LampFrame, low: Vec3, high: Vec3) -> bool {
        let (Some(levels), Some(places)) = (self.far.get(index), frame.footprint(low, high)) else {
            return true;
        };
        let near = frame.position.clamp(low, high).distance(frame.position);
        let last = near + (high - low).length();
        let needed = near - SLACK - last * SLACK_ANGLE / SLACK_FACING;
        places
            .into_iter()
            .flatten()
            .any(|(from, to)| goes_beyond(levels, from, to, needed))
    }

    /// Octets de la texture (RGBA16 flottant) et nombre de rangées. Chaque
    /// texel porte aussi ses voisins de droite et du dessous : le shader en
    /// lit seize en quatre lectures, sans fonction propre à certains pilotes.
    pub(crate) fn atlas(&self) -> (Vec<u8>, usize) {
        let rows = self.len().div_ceil(COLUMNS).max(1);
        let width = COLUMNS * TILE;
        let mut bytes = vec![0; width * rows * TILE * TEXEL];
        let maps = self.texels.as_chunks::<{ SIDE * SIDE }>().0;
        for (index, map) in maps.iter().enumerate() {
            let at = |x: usize, y: usize| {
                let (x, y) = wrapped(x as i32 - BORDER as i32, y as i32 - BORDER as i32);
                map[y * SIDE + x]
            };
            for y in 0..TILE {
                let row = index / COLUMNS * TILE + y;
                let start = (row * width + index % COLUMNS * TILE) * TEXEL;
                let line = bytes[start..].as_chunks_mut::<TEXEL>().0;
                for (x, out) in line.iter_mut().take(TILE).enumerate() {
                    let near = [at(x, y), at(x + 1, y), at(x, y + 1), at(x + 1, y + 1)];
                    for (out, value) in out.as_chunks_mut::<2>().0.iter_mut().zip(near) {
                        *out = value.to_le_bytes();
                    }
                }
            }
        }
        (bytes, rows)
    }
}

/// Texel d'une carte, ou celui qui le prolonge au-delà d'un bord : le dépliage
/// s'y recolle, en miroir autour du milieu du bord. Pour un cône, la bordure est
/// hors de la lumière.
fn wrapped(x: i32, y: i32) -> (usize, usize) {
    let last = SIDE as i32 - 1;
    // Chaque coordonnée qui déborde se replie, et retourne l'autre.
    let fold = |over: i32, other: i32| match over {
        _ if (0..=last).contains(&over) => (over, other),
        _ if over < 0 => (-1 - over, last - other),
        _ => (2 * last + 1 - over, last - other),
    };
    let (x, y) = fold(x, y);
    let (y, x) = fold(y, x);
    (x as usize, y as usize)
}

/// Octets d'un texel de la texture.
pub(crate) const TEXEL: usize = 8;

/// Faux si aucune distance d'un rectangle (0 à 1) d'une carte n'atteint
/// `needed` ; dans le doute, vrai.
fn goes_beyond(levels: &[Vec<f32>], from: Vec2, to: Vec2, needed: f32) -> bool {
    // La lecture est lissée sur quatre texels.
    let side = SIDE as f32;
    let from = (from * side - 1.5).max(Vec2::ZERO).as_uvec2();
    let to = (to * side + 1.5).min(Vec2::splat(side - 1.0)).as_uvec2();
    // Des blocs bien plus petits que le rectangle : de gros blocs
    // déborderaient sur des directions dégagées, et rien ne serait caché.
    let span = (to - from).max_element().max(1);
    let level = (span.ilog2() as usize)
        .saturating_sub(4)
        .min(levels.len() - 1);
    let (shift, side) = (level as u32 + 1, SIDE >> (level + 1));
    (from.y >> shift..=to.y >> shift).any(|y| {
        let row = y as usize * side;
        let blocks = row + (from.x >> shift) as usize..=row + (to.x >> shift) as usize;
        levels[level][blocks].iter().any(|far| *far >= needed)
    })
}

/// Cartes des lampes de la carte affichée, utilisées si
/// [`Lighting::lamp_shadows`](crate::Lighting::lamp_shadows) le demande.
#[derive(Resource, Clone, Debug, Default, ExtractResource)]
#[extract_app(RenderApp)]
pub struct LampShadows {
    pub maps: Option<Arc<LampMaps>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sphere(count: usize) -> impl Iterator<Item = Vec3> {
        (0..count).map(move |i| {
            let y = 1.0 - 2.0 * (i as f32 + 0.5) / count as f32;
            let (sin, cos) = (i as f32 * 2.399_963).sin_cos();
            Vec3::new(cos, 0.0, sin) * (1.0 - y * y).sqrt() + Vec3::Y * y
        })
    }

    #[test]
    fn unfolding_is_the_inverse_of_folding() {
        for d in sphere(5000) {
            let back = unfold(fold(d) * 2.0 - 1.0);
            assert!(back.distance(d) < 1e-3, "{d} : {back}");
        }
    }

    /// Au-delà d'un bord, on continue dans la même direction : pas de couture.
    #[test]
    fn the_border_continues_the_directions() {
        let frame = LampFrame {
            position: Vec3::ZERO,
            cone: None,
        };
        let last = SIDE as i32 - 1;
        for along in -2..=last + 2 {
            for (inside, outside) in [
                ((0, along), (-1, along)),
                ((last, along), (last + 1, along)),
            ] {
                for swap in [false, true] {
                    let [a, b] = [inside, outside].map(|(x, y)| {
                        let (x, y) = if swap { (y, x) } else { (x, y) };
                        let (x, y) = wrapped(x, y);
                        frame.direction(x, y)
                    });
                    assert!(
                        a.angle_between(b) < 0.06,
                        "{inside:?} {outside:?} : {a} {b}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_fold_moves_no_faster_than_stated() {
        for d in sphere(5000) {
            for side in [
                Vec3::X,
                Vec3::Y,
                Vec3::Z,
                Vec3::ONE,
                Vec3::new(1.0, -1.0, 0.3),
            ] {
                let step = 1e-3;
                let turned = (d + d.cross(side).normalize_or_zero() * step).normalize();
                let moved = (fold(turned) - fold(d)).abs().max_element();
                // Un saut au bord du dépliage est traité à part.
                assert!(moved < FOLD_SLOPE * step || moved > 0.02, "{d} : {moved}");
            }
        }
    }

    /// Un mur à 2 m, tourné dans plusieurs sens : aucune case vue n'est jugée
    /// cachée, et la plupart de celles qui sont derrière le sont.
    #[test]
    fn a_wall_hides_the_cells_behind_it() {
        for (cone, toward) in [
            (None, Vec3::X),
            (None, Vec3::NEG_Z),
            (None, Vec3::NEG_Y),
            (None, Vec3::new(0.6, -0.5, 0.4)),
            (Some(0.7), Vec3::X),
            (Some(1.3), Vec3::new(-0.3, -0.8, 0.1)),
        ] {
            let toward = toward.normalize();
            let light = MapLight {
                position: Vec3::new(0.3, 0.2, -0.4),
                rotation: Quat::from_rotation_arc(Vec3::NEG_Z, toward),
                radiance: [9.0; 3],
                cone,
                projected: false,
                projection: None,
            };
            let frame = LampFrame::new(&light);
            let texels = (0..SIDE * SIDE)
                .map(|i| {
                    let along = frame.direction(i % SIDE, i / SIDE).dot(toward);
                    let wall = if along > 0.0 { 2.0 / along } else { 64.0 };
                    f16::from_f32(wall.min(64.0))
                })
                .collect();
            let maps = LampMaps::new(texels).unwrap();
            let (mut hidden, mut behind) = (0, 0);
            for i in 0..8000 {
                let r = |k: usize| ((i * k) % 1009) as f32 / 1009.0 * 40.0 - 20.0;
                let low = Vec3::new(r(17), r(131), r(577));
                let seen = maps.reaches(0, &frame, low, low + 2.0);
                // Profondeur du centre et des coins derrière la lampe.
                let center = low + 1.0 - light.position;
                let depth = center.dot(toward);
                let margin = toward.abs().element_sum();
                if !light.reaches(60.0, low, low + 2.0) {
                    // Hors du cône : jamais éclairée, la réponse est libre.
                } else if depth - margin < 2.0 {
                    assert!(seen, "{cone:?} {toward} : {low}");
                } else if depth > 5.0 && center.length() < depth * 1.6 {
                    behind += 1;
                    hidden += usize::from(!seen);
                }
            }
            // Le reste est gardé par prudence, surtout au loin.
            assert!(
                hidden * 100 > behind * 55,
                "{cone:?} {toward} : {hidden} / {behind}"
            );
        }
    }
}
