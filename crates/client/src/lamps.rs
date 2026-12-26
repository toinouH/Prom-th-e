// SPDX-License-Identifier: MIT
//! Calcul des ombres des lampes de la carte (voir [`client_render::lamps`]) :
//! des rayons lancés depuis chaque lampe dans la géométrie de collision. Fait
//! une fois par carte, en arrière-plan, puis gardé dans `cache/`.
//!
//! Les lampes du jeu sont posées dans leur luminaire, dont la coque les
//! enfermerait. Deux règles, choisies par essais, la laissent passer : les
//! premiers centimètres ne comptent pas, et une face vue de dos tout près non
//! plus.
//!
//! Limite : une vitre arrête la lumière comme un mur.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bevy::prelude::*;
use client_render::lamps::SIDE;
use client_render::{LampFrame, LampMaps, LampShadows, Lighting, LightingLevel, MapLight};
use half::f16;
use promethee_sim::collision::CollisionMesh;

use crate::probes;
use crate::sandbox::MapWorld;
use crate::sim::MapScene;

/// Distance notée quand rien n'arrête le rayon : plus que toute portée.
const FAR: f32 = 64.0;
/// Début des rayons, en mètres : dans le luminaire.
const START: f32 = 0.25;
/// Jusqu'à cette distance, une face vue de dos est la coque du luminaire.
const SHELL: f32 = 1.0;
/// Faces de coque traversées au plus.
const SHELL_FACES: usize = 6;

const TEXELS: usize = SIDE * SIDE;

/// Calcul en cours : rempli par le fil d'arrière-plan.
#[derive(Resource)]
pub struct Baking(Arc<Mutex<Option<LampMaps>>>);

/// Vrai si l'éclairage se sert des ombres des lampes (aucune lampe au niveau
/// bas : rien à calculer sur une petite machine).
pub fn wanted(lighting: &Lighting) -> bool {
    lighting.lamp_shadows && lighting.level > LightingLevel::Low
}

pub fn start(
    mut commands: Commands,
    lighting: Res<Lighting>,
    world: Option<Res<MapWorld>>,
    map: Option<Res<MapScene>>,
    baking: Option<Res<Baking>>,
) {
    let (true, Some(world), Some(map), None) = (wanted(&lighting), world, map, baking) else {
        return;
    };
    let result = Arc::new(Mutex::new(None));
    commands.insert_resource(Baking(result.clone()));
    // Les lampes dans le repère de la géométrie.
    let mut lights = map.lights.as_ref().clone();
    for light in &mut lights {
        light.position.y -= map.offset;
    }
    let mesh = world.mesh.clone();
    let head = head(world.checksum, &lights);
    let cache = crate::config::exe_dir().map(|dir| path(&dir, world.checksum));
    let started = std::thread::Builder::new()
        .name("ombres des lampes".into())
        .spawn(move || {
            let known = cache
                .as_deref()
                .and_then(|path| read(&std::fs::read(path).ok()?, &head, lights.len()));
            let maps = known.or_else(|| {
                let now = Instant::now();
                info!("ombres des lampes : calcul en cours, une seule fois pour cette carte");
                let texels = bake(&mesh, &lights);
                info!(
                    "ombres des lampes : {} lampe(s), calculées en {:.1} s",
                    lights.len(),
                    now.elapsed().as_secs_f32()
                );
                if let Some(path) = &cache
                    && let Err(error) = probes::write(path, &bytes(&head, &texels))
                {
                    warn!("ombres des lampes : {} : {error}", path.display());
                }
                LampMaps::new(texels)
            });
            *result.lock().expect("lampes") = Some(maps.unwrap_or_default());
        });
    if let Err(error) = started {
        error!("ombres des lampes : {error}");
    }
}

/// Donne les cartes au rendu dès qu'elles sont prêtes.
pub fn follow(baking: Option<Res<Baking>>, mut shadows: ResMut<LampShadows>) {
    if let Some(baking) = baking
        && shadows.maps.is_none()
        && let Some(maps) = baking.0.lock().expect("lampes").take()
    {
        shadows.maps = Some(Arc::new(maps));
    }
}

/// Fichier gardé : à augmenter quand le calcul ou le format change.
const VERSION: u32 = 1;

fn path(folder: &Path, checksum: u64) -> PathBuf {
    let name = format!("lampes-{checksum:016x}.bin");
    folder.join("cache").join(name)
}

/// Début du fichier : ce dont dépendent les cartes. `DefaultHasher` peut
/// changer d'une version de Rust à l'autre : le calcul est alors refait.
fn head(checksum: u64, lights: &[MapLight]) -> Vec<u8> {
    let mut hasher = DefaultHasher::new();
    for light in lights {
        // Au millimètre : le décalage de la carte ôté laisse un arrondi.
        let place = (light.position * 1000.0).round().as_ivec3();
        place.to_array().hash(&mut hasher);
        light
            .rotation
            .to_array()
            .map(f32::to_bits)
            .hash(&mut hasher);
        light.cone.map(f32::to_bits).hash(&mut hasher);
    }
    let mut head = b"PLMP".to_vec();
    head.extend(VERSION.to_le_bytes());
    head.extend(checksum.to_le_bytes());
    head.extend(hasher.finish().to_le_bytes());
    head
}

fn bytes(head: &[u8], texels: &[f16]) -> Vec<u8> {
    let mut bytes = head.to_vec();
    bytes.extend(texels.iter().flat_map(|v| v.to_le_bytes()));
    bytes
}

/// `None` : fichier d'une autre carte ou version, ou abîmé.
fn read(bytes: &[u8], head: &[u8], lights: usize) -> Option<LampMaps> {
    let (pairs, extra) = bytes.strip_prefix(head)?.as_chunks::<2>();
    let texels: Vec<f16> = pairs.iter().map(|b| f16::from_le_bytes(*b)).collect();
    let valid =
        extra.is_empty() && texels.len() == lights * TEXELS && texels.iter().all(|v| v.is_finite());
    valid.then(|| LampMaps::new(texels)).flatten()
}

/// Distances au premier obstacle, `TEXELS` par lampe.
fn bake(mesh: &CollisionMesh, lights: &[MapLight]) -> Vec<f16> {
    let mesh = probes::visible(mesh);
    let mut texels = vec![f16::ZERO; lights.len() * TEXELS];
    let tasks: Vec<_> = lights
        .iter()
        .zip(texels.as_chunks_mut::<TEXELS>().0)
        .map(Mutex::new)
        .collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..probes::workers() {
            scope.spawn(|| {
                while let Some(task) = tasks.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let mut task = task.lock().expect("lampe");
                    let (light, map) = &mut *task;
                    let frame = LampFrame::new(light);
                    for (index, texel) in map.iter_mut().enumerate() {
                        let direction = frame.direction(index % SIDE, index / SIDE);
                        *texel = f16::from_f32(reach(&mesh, light.position, direction));
                    }
                }
            });
        }
    });
    drop(tasks);
    texels
}

/// Distance parcourue par la lumière, la coque du luminaire traversée.
fn reach(mesh: &CollisionMesh, lamp: Vec3, direction: Vec3) -> f32 {
    let mut from = START;
    for _ in 0..SHELL_FACES {
        let origin = lamp + direction * from;
        let Some(hit) = mesh.raycast(origin.to_array(), direction.to_array(), FAR - from) else {
            return FAR;
        };
        let distance = from + hit.distance;
        if distance > SHELL || !probes::seen_from_behind(mesh, hit.triangle, direction) {
            return distance;
        }
        from = distance + 1e-3;
    }
    from
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Boîte fermée, faces vers l'extérieur.
    fn cube(center: Vec3, half: f32) -> CollisionMesh {
        let corner = |i: u32| {
            let pick = |bit: u32| if i >> bit & 1 > 0 { half } else { -half };
            (center + Vec3::new(pick(0), pick(1), pick(2))).to_array()
        };
        let quads = [
            [0, 4, 6, 2],
            [1, 3, 7, 5],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 2, 3, 1],
            [4, 5, 7, 6],
        ];
        let triangles = quads
            .iter()
            .flat_map(|[a, b, c, d]| [[*a, *b, *c], [*a, *c, *d]])
            .collect();
        CollisionMesh::new((0..8).map(corner).collect(), triangles)
    }

    #[test]
    fn light_leaves_its_fixture_but_not_a_room() {
        let shell = cube(Vec3::ZERO, 0.6);
        assert_eq!(reach(&shell, Vec3::ZERO, Vec3::X), FAR);
        // De l'extérieur, la même boîte est un obstacle.
        let away = reach(&shell, Vec3::new(-5.0, 0.0, 0.0), Vec3::X);
        assert!((away - 4.4).abs() < 1e-3, "{away}");
        // Une pièce vue de l'intérieur arrête la lumière, même de dos.
        let room = cube(Vec3::ZERO, 4.0);
        assert!((reach(&room, Vec3::ZERO, Vec3::X) - 4.0).abs() < 1e-3);
    }

    #[test]
    fn kept_maps_are_read_back_only_for_the_same_lamps() {
        let light = |x: f32| MapLight {
            position: Vec3::new(x, 0.0, 0.0),
            rotation: Quat::IDENTITY,
            radiance: [1.0; 3],
            cone: None,
            projected: false,
            projection: None,
        };
        let lights = [light(0.0), light(3.0)];
        let texels = bake(&cube(Vec3::new(1.5, 0.0, 0.0), 0.5), &lights);
        let first = head(7, &lights);
        let file = bytes(&first, &texels);
        assert_eq!(read(&file, &first, 2), LampMaps::new(texels));
        assert!(read(&file, &head(8, &lights), 2).is_none());
        assert!(read(&file, &head(7, &[light(0.0), light(4.0)]), 2).is_none());
        assert!(read(&file[..file.len() - 2], &first, 2).is_none());
    }
}
