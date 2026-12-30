// SPDX-License-Identifier: MIT
//! Effets visuels des capacités, joués d'après `fx.json` : rubans et
//! particules du jeu, traduits par l'importeur.
//!
//! Tout se déduit de l'heure où l'effet a commencé : rien n'avance d'une image
//! à l'autre. Une couche tient en une instance par vignette, dont chaque os
//! place un carré ; un ruban, en une seule, dont chaque os place une section.

use std::collections::BTreeMap;
use std::sync::Arc;

use bevy::prelude::*;
use client_assets::fx::{FRAMES, Fx, Layer, MOST, Shape, Spread};
use client_assets::model::{MeshPart, ModelMesh, Vertex};
use client_assets::rig::{self, Rig, SEGMENTS};
use client_assets::texture::TextureData;
use client_render::{ModelInstance, PartMaterial, Shown};

use crate::sim::material;

/// Carrés d'une instance, et sections d'un ruban.
const QUADS: usize = 64;
const SECTIONS: usize = 32;
/// Le bond du jeu est instantané : le ruban, lui, se déroule en ce temps, en
/// secondes. C'est à nous : l'effet ne le dit pas.
const TRAVEL: f64 = 0.08;
/// À la première personne, rien plus près de l'œil que ça, en mètres.
const NEAR: f32 = 0.5;
/// Un ruban s'amincit en approchant de l'œil, quelle que soit la vue : la
/// caméra passe souvent dans l'axe du bond.
const THIN: f32 = 4.0;

/// Une couche et son image.
type Ready = (Layer, Arc<[PartMaterial]>);

/// Effets d'une capacité, prêts à jouer.
#[derive(Debug, Default)]
struct Loaded {
    start: Arc<[Ready]>,
    trail: Arc<[Ready]>,
    end: Arc<[Ready]>,
}

/// Effets des capacités d'un héros.
#[derive(Debug, Default)]
pub struct AbilityFx {
    abilities: [Option<Loaded>; 2],
}

impl AbilityFx {
    /// `image` lit une image du paquet ; une couche sans la sienne est oubliée.
    pub fn new(
        abilities: BTreeMap<String, Fx>,
        image: impl Fn(&str) -> Option<TextureData>,
    ) -> Self {
        let ready = |layers: Vec<Layer>| -> Arc<[Ready]> {
            let ready = layers.into_iter().filter_map(|layer| {
                let texture = Arc::new(image(&layer.image)?);
                let lit = PartMaterial {
                    additive: true,
                    ..material(Some(texture))
                };
                Some((layer, Arc::from([lit])))
            });
            ready.collect()
        };
        let mut found = Self::default();
        for (name, fx) in abilities {
            let slot = match name.as_str() {
                "ability1" => 0,
                "ability2" => 1,
                _ => continue,
            };
            found.abilities[slot] = Some(Loaded {
                start: ready(fx.start),
                trail: ready(fx.trail),
                end: ready(fx.end),
            });
        }
        found
    }
}

/// Une particule : tout ce que le hasard a décidé à sa naissance.
#[derive(Clone, Copy, Debug)]
struct Particle {
    layer: usize,
    born: f64,
    life: f32,
    size: f32,
    at: Vec3,
    speed: Vec3,
    roll: f32,
}

/// Un effet en cours.
#[derive(Debug)]
struct Playing {
    layers: Arc<[Ready]>,
    at: f64,
    /// Chemin de ce qui porte les rubans : pieds, et quand.
    path: Vec<(Vec3, f64)>,
    particles: Vec<Particle>,
    until: f64,
}

/// Effets de capacité affichés.
#[derive(Debug, Default)]
pub struct Playback {
    playing: Vec<Playing>,
    meshes: Option<Meshes>,
    seed: u32,
}

impl Playback {
    /// La capacité `slot` part de `from` ; un bond arrive déjà en `to`.
    pub fn start(&mut self, fx: &AbilityFx, slot: usize, [from, to]: [Vec3; 2], now: f64) {
        let Some(Some(loaded)) = fx.abilities.get(slot) else {
            return;
        };
        self.play(&loaded.start, vec![(from, now)], now);
        const STEPS: u8 = 4;
        let path = (0..=STEPS).map(|step| {
            let part = f32::from(step) / f32::from(STEPS);
            (from.lerp(to, part), now - TRAVEL * (1.0 - f64::from(part)))
        });
        self.play(&loaded.trail, path.collect(), now - TRAVEL);
    }

    /// Elle finit en `at`.
    pub fn end(&mut self, fx: &AbilityFx, slot: usize, at: Vec3, now: f64) {
        if let Some(Some(loaded)) = fx.abilities.get(slot) {
            self.play(&loaded.end, vec![(at, now)], now);
        }
    }

    fn play(&mut self, layers: &Arc<[Ready]>, path: Vec<(Vec3, f64)>, now: f64) {
        let (Some(first), Some(last)) = (path.first(), path.last()) else {
            return;
        };
        if layers.is_empty() {
            return;
        }
        self.seed = self.seed.wrapping_add(1);
        let mut random = Random(self.seed.wrapping_mul(0x9E37_79B9) | 1);
        let mut particles = Vec::new();
        let mut until = now;
        for (index, (layer, _)) in layers.iter().enumerate() {
            let longest = layer.life[0] + layer.life[1].max(0.0);
            until = until.max(now + f64::from(layer.start + layer.emit + longest));
            let Shape::Sprite {
                count,
                rate,
                speed,
                aim,
                spin,
                radius,
                tall,
                along,
                ..
            } = layer.shape
            else {
                continue;
            };
            let burst = random.within(count).round().clamp(0.0, MOST) as u16;
            let after = (rate * layer.emit).clamp(0.0, MOST - f32::from(burst)) as u16;
            let births = (0..burst)
                .map(|_| 0.0)
                .chain((1..=after).map(|k| f32::from(k) / rate));
            for late in births {
                let place = if along {
                    first.0.lerp(last.0, random.next())
                } else {
                    first.0
                };
                let away = random.direction();
                let offset = away * radius * random.next().cbrt();
                let up = Vec3::Y * (layer.height + random.within(tall));
                let toward = aim.map_or(offset.normalize_or(away), Vec3::from);
                particles.push(Particle {
                    layer: index,
                    born: now + f64::from(layer.start + late),
                    life: random.within(layer.life),
                    size: random.within(layer.size),
                    at: place + up + offset,
                    speed: toward * random.within(speed),
                    roll: if spin {
                        random.next() * std::f32::consts::TAU
                    } else {
                        0.0
                    },
                });
            }
        }
        self.playing.push(Playing {
            layers: layers.clone(),
            at: now,
            path,
            particles,
            until,
        });
    }

    /// Instances de cette image. `feet` : là où est le joueur, que suivent ses
    /// rubans tant qu'ils sont émis.
    pub fn draw(
        &mut self,
        (eye, first_person): (Vec3, bool),
        feet: Vec3,
        now: f64,
        out: &mut Vec<ModelInstance>,
    ) {
        self.playing.retain(|playing| now < playing.until);
        let meshes = self.meshes.get_or_insert_with(Meshes::new);
        // De tout près, une image couvrirait l'écran.
        let near = |at: Vec3, size: f32| first_person && at.distance(eye) < size * 0.5 + NEAR;
        for playing in &mut self.playing {
            let emit = playing.layers.iter().filter_map(|(layer, _)| {
                matches!(layer.shape, Shape::Ribbon).then_some(layer.start + layer.emit)
            });
            if now < playing.at + f64::from(emit.fold(0.0, f32::max)) {
                playing.path.push((feet, now));
            }
            for (index, (layer, image)) in playing.layers.iter().enumerate() {
                if let Shape::Sprite { turn, .. } = layer.shape {
                    let mut frames: [Vec<Mat4>; FRAMES] = std::array::from_fn(|_| Vec::new());
                    for particle in playing.particles.iter().filter(|p| p.layer == index) {
                        let age = (now - particle.born) as f32;
                        let part = age / particle.life;
                        if !(0.0..1.0).contains(&part) {
                            continue;
                        }
                        let at = particle.at + particle.speed * age;
                        let size = particle.size * along(&layer.growth, part);
                        if size <= 1e-4 || near(at, size) {
                            continue;
                        }
                        let facing =
                            Quat::from_rotation_arc(Vec3::Z, (eye - at).normalize_or(Vec3::Z));
                        let roll = Quat::from_rotation_z(particle.roll + turn * part);
                        frames[(part * FRAMES as f32) as usize].push(
                            Mat4::from_scale_rotation_translation(
                                Vec3::splat(size),
                                facing * roll,
                                at,
                            ),
                        );
                    }
                    for (mesh, places) in meshes.frames.iter().zip(&frames) {
                        let groups = places.chunks(QUADS);
                        out.extend(groups.map(|places| placed(mesh, places, QUADS, image)));
                    }
                } else if let Some(places) = playing.ribbon(layer, eye, now) {
                    out.push(placed(&meshes.ribbon, &places, SECTIONS, image));
                }
            }
        }
    }
}

impl Playing {
    /// Place de chaque section d'un ruban, de sa tête à sa queue.
    fn ribbon(&self, layer: &Layer, eye: Vec3, now: f64) -> Option<Vec<Mat4>> {
        let up = Vec3::Y * layer.height;
        let (first, last) = (self.path.first()?, self.path.last()?);
        let emitted = self.at + f64::from(layer.start + layer.emit);
        let (from, to) = (first.1, last.1.min(emitted));
        // Toute la queue est déjà éteinte.
        if now - to >= f64::from(layer.life[0]) || first.0.distance(last.0) < 0.05 {
            return None;
        }
        let points = (0..SECTIONS).map(|section| {
            let age = section as f64 / (SECTIONS - 1) as f64 * f64::from(layer.life[0]);
            self.place((now - age).clamp(from, to)) + up
        });
        let points: Vec<Vec3> = points.collect();
        // Une section arrêtée garde la direction de la précédente.
        let mut across = Vec3::Y;
        let sections = points.iter().enumerate().map(|(index, &at)| {
            let next = points[(index + 1).min(SECTIONS - 1)];
            let path = points[index.saturating_sub(1)] - next;
            if let Some(side) = path.cross(eye - at).try_normalize() {
                across = side;
            }
            let part = index as f32 / (SECTIONS - 1) as f32;
            let width =
                layer.size[0] * along(&layer.growth, part) * (at.distance(eye) / THIN).min(1.0);
            let facing = (eye - at).normalize_or(Vec3::Z);
            Mat4::from_cols(
                across.cross(facing).extend(0.0),
                (across * width).extend(0.0),
                facing.extend(0.0),
                at.extend(1.0),
            )
        });
        Some(sections.collect())
    }

    /// Où était le joueur à cet instant.
    fn place(&self, when: f64) -> Vec3 {
        let after = self.path.partition_point(|(_, at)| *at < when);
        let (Some(&b), Some(&a)) = (
            self.path.get(after).or(self.path.last()),
            self.path.get(after.saturating_sub(1)),
        ) else {
            return Vec3::ZERO;
        };
        let part = (when - a.1) / (b.1 - a.1).max(1e-6);
        a.0.lerp(b.0, part.clamp(0.0, 1.0) as f32)
    }
}

/// Valeur d'une courbe en huit points, de 0 à 1.
fn along(curve: &[f32; FRAMES], part: f32) -> f32 {
    let at = part.clamp(0.0, 1.0) * (FRAMES - 1) as f32;
    let (low, high) = (at as usize, (at as usize + 1).min(FRAMES - 1));
    curve[low] + (curve[high] - curve[low]) * at.fract()
}

/// Instance dont chaque os est à sa place du monde ; les autres sont écrasés.
fn placed(
    mesh: &Arc<ModelMesh>,
    places: &[Mat4],
    bones: usize,
    image: &Arc<[PartMaterial]>,
) -> ModelInstance {
    let reach = |place: &Mat4| {
        let axes = place.x_axis.truncate().length() + place.y_axis.truncate().length();
        (place.w_axis.truncate(), axes)
    };
    let edges = || places.iter().map(reach);
    let low = edges().fold(Vec3::INFINITY, |low, (at, r)| low.min(at - r));
    let high = edges().fold(Vec3::NEG_INFINITY, |high, (at, r)| high.max(at + r));
    // La boîte du maillage, de côté 1, doit tout couvrir : le reste est écarté
    // de l'écran.
    let center = (low + high) * 0.5;
    let size = (high - low).max_element().max(0.01);
    let to_local = Mat4::from_scale(Vec3::splat(1.0 / size)) * Mat4::from_translation(-center);
    let mut pose = vec![Mat4::ZERO; bones];
    for (bone, place) in pose.iter_mut().zip(places) {
        *bone = to_local * *place;
    }
    ModelInstance {
        shown: Shown::Everywhere,
        pose: Some(pose.into()),
        mesh: mesh.clone(),
        transform: Mat4::from_scale_rotation_translation(Vec3::splat(size), Quat::IDENTITY, center),
        materials: Some(image.clone()),
    }
}

#[derive(Debug)]
struct Meshes {
    /// Des carrés, pour chaque vignette d'une image.
    frames: [Arc<ModelMesh>; FRAMES],
    ribbon: Arc<ModelMesh>,
}

impl Meshes {
    fn new() -> Self {
        let frames = std::array::from_fn(|frame| {
            let mut mesh = ModelMesh::default();
            for quad in 0..QUADS {
                let first = mesh.vertices.len() as u32;
                for (x, y) in [(-0.5f32, -0.5f32), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)] {
                    // En deçà du bord, pour ne pas mordre sur la voisine.
                    let u = (frame as f32 + 0.5 + x * 0.96) / FRAMES as f32;
                    let uv = [u, 0.5 - y * 0.96];
                    mesh.vertices.push(corner([x, y, 0.0], uv, quad));
                }
                let corners = [0, 1, 2, 0, 2, 3];
                mesh.indices.extend(corners.map(|index| first + index));
            }
            Arc::new(finish(mesh))
        });
        let mut ribbon = ModelMesh::default();
        for section in 0..SECTIONS {
            let u = 0.01 + 0.98 * section as f32 / (SECTIONS - 1) as f32;
            for y in [-0.5, 0.5] {
                ribbon
                    .vertices
                    .push(corner([0.0, y, 0.0], [u, 0.5 - y * 0.96], section));
            }
            if section > 0 {
                let first = section as u32 * 2 - 2;
                // Les deux faces : le ruban se tord.
                let sides = [0, 2, 3, 0, 3, 1, 0, 3, 2, 0, 1, 3];
                ribbon.indices.extend(sides.map(|index| first + index));
            }
        }
        Self {
            frames,
            ribbon: Arc::new(finish(ribbon)),
        }
    }
}

fn corner(position: [f32; 3], uv: [f32; 2], bone: usize) -> Vertex {
    Vertex {
        position,
        normal: [0.0, 0.0, 1.0],
        color: [1.0; 3],
        uv,
        weight: 1.0,
        uv1: rig::pack([(bone as u16, 1.0)]),
        tangent: [0; 4],
    }
}

fn finish(mut mesh: ModelMesh) -> ModelMesh {
    mesh.bounds = [[-0.5; 3], [0.5; 3]];
    mesh.parts = vec![MeshPart {
        first_index: 0,
        index_count: mesh.indices.len() as u32,
    }];
    mesh.rig = Some(Rig {
        pivots: [Vec3::ZERO; SEGMENTS],
        skeleton: None,
    });
    mesh
}

/// Hasard de l'affichage seul (xorshift) : la partie n'en dépend pas.
struct Random(u32);

impl Random {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / (1 << 24) as f32
    }

    fn within(&mut self, [low, more]: Spread) -> f32 {
        low + more * self.next()
    }

    fn direction(&mut self) -> Vec3 {
        let up = self.next() * 2.0 - 1.0;
        let (sin, cos) = (self.next() * std::f32::consts::TAU).sin_cos();
        let flat = (1.0 - up * up).max(0.0).sqrt();
        Vec3::new(sin * flat, up, cos * flat)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(shape: Shape) -> Layer {
        Layer {
            image: "essai.dds".to_owned(),
            start: 0.0,
            emit: 0.3,
            height: 1.0,
            life: [0.4, 0.0],
            size: [0.2, 0.0],
            growth: [1.0; FRAMES],
            shape,
        }
    }

    fn fx(trail: Vec<Layer>, end: Vec<Layer>) -> AbilityFx {
        let image = TextureData {
            format: client_assets::texture::Format::Rgba8Srgb,
            width: 1,
            height: 1,
            mips: 1,
            data: vec![255; 4],
        };
        let fx = Fx {
            trail,
            end,
            ..Fx::default()
        };
        AbilityFx::new([("ability1".to_owned(), fx)].into(), |_| {
            Some(image.clone())
        })
    }

    fn places(instance: &ModelInstance) -> Vec<Vec3> {
        let pose = instance.pose.as_ref().unwrap().iter();
        pose.filter(|bone| **bone != Mat4::ZERO)
            .map(|bone| (instance.transform * *bone).w_axis.truncate())
            .collect()
    }

    /// Le ruban va de l'arrivée au départ du bond, sans trou, puis s'éteint.
    #[test]
    fn a_ribbon_runs_from_the_player_back_to_the_start() {
        let fx = fx(vec![layer(Shape::Ribbon)], Vec::new());
        let (from, to) = (Vec3::ZERO, Vec3::Z * 7.0);
        let mut playback = Playback::default();
        playback.start(&fx, 0, [from, to], 5.0);
        let mut out = Vec::new();
        let eye = (Vec3::new(9.0, 2.0, 3.0), false);
        playback.draw(eye, to, 5.0, &mut out);
        let points = places(&out[0]);
        assert_eq!((out.len(), points.len()), (1, SECTIONS));
        assert!(points[0].distance(to + Vec3::Y) < 1e-3, "{:?}", points[0]);
        assert!(points[SECTIONS - 1].distance(from + Vec3::Y) < 1e-3);
        assert!(points.windows(2).all(|p| p[1].z <= p[0].z + 1e-3));
        out.clear();
        playback.draw(eye, to, 6.0, &mut out);
        assert!(out.is_empty() && playback.playing.is_empty());
    }

    /// Une gerbe : toutes ses particules, en aussi peu d'instances que possible.
    #[test]
    fn sprites_share_their_instances_and_die() {
        let sprite = Shape::Sprite {
            count: [100.0, 0.0],
            rate: 0.0,
            speed: [2.0, 0.0],
            aim: None,
            spin: true,
            turn: 0.0,
            radius: 0.5,
            tall: [0.0; 2],
            along: false,
        };
        let fx = fx(Vec::new(), vec![layer(sprite)]);
        let mut playback = Playback::default();
        playback.end(&fx, 0, Vec3::X, 1.0);
        playback.end(&fx, 1, Vec3::X, 1.0);
        let mut out = Vec::new();
        playback.draw((Vec3::ZERO, false), Vec3::ZERO, 1.2, &mut out);
        let points: Vec<Vec3> = out.iter().flat_map(places).collect();
        assert_eq!((out.len(), points.len()), (2, 100));
        let center = Vec3::new(1.0, 1.0, 0.0);
        let reach = 0.5 + 2.0 * 0.2 + 1e-3;
        assert!(points.iter().all(|p| p.distance(center) < reach));
        out.clear();
        playback.draw((Vec3::ZERO, false), Vec3::ZERO, 1.8, &mut out);
        assert!(out.is_empty());
    }
}
