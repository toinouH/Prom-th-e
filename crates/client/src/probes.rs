// SPDX-License-Identifier: MIT
//! Sondes de ciel : part du ciel visible depuis chaque point de la carte.
//!
//! Sans elles, l'ambiance est la même partout : un sol sous un toit reçoit
//! autant de ciel que dehors. Des rayons lancés dans la géométrie de collision
//! (tous les triangles affichés, sauf les volumes invisibles) mesurent ce qui
//! le cache. Calcul fait une fois par carte, en arrière-plan, au premier usage
//! du réglage ; le shader ne lit ensuite qu'une petite texture 3D.
//!
//! Limites : une vitre cache le ciel comme un mur, et une cloison plus fine
//! qu'une case laisse passer un peu de clarté.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use bevy::prelude::*;
use client_render::{Lighting, SkyGrid, SkyProbes};
use promethee_sim::collision::{Aabb, CollisionMesh};

use crate::sandbox::MapWorld;
use crate::sim::MapScene;

/// Écart entre deux sondes, en mètres.
const CELL: f32 = 2.0;
/// Zone couverte autour du point d'apparition (demi-côtés, en mètres). Au
/// delà, le ciel compte comme dégagé.
const REACH: Vec3 = Vec3::new(128.0, 32.0, 128.0);
/// Rayons par sonde, répartis sur l'hémisphère du ciel.
const RAYS: usize = 32;
/// Un obstacle plus loin ne cache rien : les décors lointains et la voûte
/// du ciel ne sont pas des toits.
const FAR: f32 = 80.0;
/// Passes de remplissage des sondes enfermées dans la matière.
const FILL_PASSES: usize = 3;

pub struct ProbesPlugin;

impl Plugin for ProbesPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, (start, follow));
    }
}

/// Vrai si l'éclairage demande des sondes qui ne sont pas encore prêtes.
pub fn missing(lighting: &Lighting, probes: &SkyProbes, world: Option<&MapWorld>) -> bool {
    lighting.sky && world.is_some() && probes.grid.is_none()
}

/// Calcul en cours : rempli par le fil d'arrière-plan.
#[derive(Resource)]
struct Baking(Arc<std::sync::Mutex<Option<SkyGrid>>>);

fn start(
    mut commands: Commands,
    lighting: Res<Lighting>,
    world: Option<Res<MapWorld>>,
    baking: Option<Res<Baking>>,
) {
    let (true, Some(world), None) = (lighting.sky, world, baking) else {
        return;
    };
    let result = Arc::new(std::sync::Mutex::new(None));
    commands.insert_resource(Baking(result.clone()));
    let (mesh, spawn) = (world.mesh.clone(), Vec3::from(world.spawn));
    let started = std::thread::Builder::new()
        .name("sondes de ciel".into())
        .spawn(move || {
            let now = Instant::now();
            // Rien à cacher : une sonde qui voit tout le ciel.
            let clear = || SkyGrid::new(Vec3::ZERO, CELL, UVec3::ONE, [Vec4::new(0., 0.5, 0., 1.)]);
            let grid = bake(&mesh, spawn).unwrap_or_else(clear);
            info!(
                "sondes de ciel : {} tous les {CELL} m, calculées en {:.1} s",
                grid.size,
                now.elapsed().as_secs_f32()
            );
            *result.lock().expect("sondes") = Some(grid);
        });
    if let Err(error) = started {
        error!("sondes de ciel : {error}");
    }
}

/// Donne la grille au rendu dès qu'elle est prête, décalée comme la carte.
fn follow(baking: Option<Res<Baking>>, map: Option<Res<MapScene>>, mut probes: ResMut<SkyProbes>) {
    if let Some(baking) = baking
        && probes.grid.is_none()
        && let Some(grid) = baking.0.lock().expect("sondes").take()
    {
        probes.grid = Some(Arc::new(grid));
    }
    if let Some(map) = map
        && probes.offset != map.offset
    {
        probes.offset = map.offset;
    }
}

/// Directions réparties également sur l'hémisphère du haut (spirale de
/// Fibonacci).
fn sky_directions() -> [Vec3; RAYS] {
    let golden = std::f32::consts::PI * (3.0 - 5f32.sqrt());
    std::array::from_fn(|i| {
        let y = (i as f32 + 0.5) / RAYS as f32;
        let ring = (1.0 - y * y).sqrt();
        let (sin, cos) = (golden * i as f32).sin_cos();
        Vec3::new(cos * ring, y, sin * ring)
    })
}

/// Un rayon sur `PROBING` cherche aussi quelle face il touche.
const PROBING: usize = 5;

/// Part de ciel vue d'un point : moyenne et direction moyenne des rayons
/// libres. `None` : le point est dans la matière (la plupart des rayons
/// touchent l'envers d'une surface).
fn look_up(mesh: &CollisionMesh, point: Vec3, directions: &[Vec3; RAYS]) -> Option<Vec4> {
    let mut open = Vec4::ZERO;
    let (mut behind, mut probing) = (0, 0);
    for (index, direction) in directions.iter().enumerate() {
        let (from, toward) = (point.to_array(), direction.to_array());
        let hidden = if index % PROBING == 0 {
            probing += 1;
            let hit = mesh.raycast(from, toward, FAR);
            if let Some(hit) = hit {
                let [a, b, c] = mesh.triangles()[hit.triangle as usize]
                    .map(|v| Vec3::from(mesh.vertices()[v as usize]));
                if (b - a).cross(c - a).dot(*direction) > 0.0 {
                    behind += 1;
                }
            }
            hit.is_some()
        } else {
            mesh.blocked(from, toward, FAR)
        };
        if !hidden {
            open += direction.extend(1.0);
        }
    }
    (behind * 2 <= probing).then_some(open / RAYS as f32)
}

/// La carte sans ses volumes invisibles.
fn visible(mesh: &CollisionMesh) -> CollisionMesh {
    let triangles = mesh
        .triangles()
        .iter()
        .zip(mesh.flags())
        .filter(|(_, flags)| **flags == 0)
        .map(|(triangle, _)| *triangle)
        .collect();
    CollisionMesh::new(mesh.vertices().to_vec(), triangles)
}

pub fn bake(mesh: &CollisionMesh, center: Vec3) -> Option<SkyGrid> {
    let filtered;
    let mesh = if mesh.flags().iter().any(|f| *f != 0) {
        filtered = visible(mesh);
        &filtered
    } else {
        mesh
    };
    let Aabb { min, max } = mesh.bounds()?;
    let low = Vec3::from(min).max(center - REACH);
    let high = Vec3::from(max).min(center + REACH) + CELL;
    if low.cmpge(high).any() {
        return None;
    }
    let size = ((high - low) / CELL).ceil().as_uvec3() + 1;
    let [w, h, d] = size.to_array().map(|n| n as usize);
    let directions = sky_directions();
    let mut values: Vec<Option<Vec4>> = vec![None; w * h * d];
    // La moitié des cœurs : le jeu tourne pendant ce temps.
    let workers = std::thread::available_parallelism().map_or(1, |n| (n.get() / 2).max(1));
    let slices: Vec<_> = values
        .chunks_mut(w * h)
        .map(std::sync::Mutex::new)
        .collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some((z, slice)) = {
                    let z = next.fetch_add(1, Ordering::Relaxed);
                    slices.get(z).map(|slice| (z, slice))
                } {
                    let mut slice = slice.lock().expect("tranche");
                    for (index, value) in slice.iter_mut().enumerate() {
                        let place = UVec3::new((index % w) as u32, (index / w) as u32, z as u32);
                        let point = low + place.as_vec3() * CELL;
                        *value = look_up(mesh, point, &directions);
                    }
                }
            });
        }
    });
    drop(slices);
    fill(&mut values, [w, h, d]);
    Some(SkyGrid::new(
        low,
        CELL,
        size,
        values.into_iter().map(Option::unwrap_or_default),
    ))
}

/// Donne aux sondes enfermées la moyenne de leurs voisines : sinon le noir
/// de l'intérieur d'un mur ou du sous-sol déteindrait sur sa surface.
fn fill(values: &mut [Option<Vec4>], [w, h, d]: [usize; 3]) {
    for _ in 0..FILL_PASSES {
        let before = values.to_vec();
        for (index, value) in values.iter_mut().enumerate() {
            if value.is_some() {
                continue;
            }
            let (x, y, z) = (index % w, index / w % h, index / (w * h));
            let neighbors = [
                (x > 0).then(|| index - 1),
                (x + 1 < w).then_some(index + 1),
                (y > 0).then(|| index - w),
                (y + 1 < h).then_some(index + w),
                (z > 0).then(|| index - w * h),
                (z + 1 < d).then_some(index + w * h),
            ];
            let known: Vec<Vec4> = neighbors
                .into_iter()
                .flatten()
                .filter_map(|n| before[n])
                .collect();
            if !known.is_empty() {
                *value = Some(known.iter().sum::<Vec4>() / known.len() as f32);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rectangle horizontal, face visible vers le haut ou vers le bas.
    fn slab(mesh: &mut (Vec<[f32; 3]>, Vec<[u32; 3]>), half: f32, y: f32, up: bool) {
        let first = mesh.0.len() as u32;
        mesh.0.extend([
            [-half, y, -half],
            [-half, y, half],
            [half, y, half],
            [half, y, -half],
        ]);
        for [a, b, c] in [[0, 1, 2], [0, 2, 3]] {
            let (b, c) = if up { (b, c) } else { (c, b) };
            mesh.1.push([first + a, first + b, first + c]);
        }
    }

    /// Sol de 40 m de côté et toit de 16 m, épais de 0,5 m, à 4 m de haut.
    fn shelter() -> CollisionMesh {
        let mut mesh = Default::default();
        slab(&mut mesh, 20.0, 0.0, true);
        slab(&mut mesh, 8.0, 4.0, false);
        slab(&mut mesh, 8.0, 4.5, true);
        CollisionMesh::new(mesh.0, mesh.1)
    }

    #[test]
    fn a_roof_hides_the_sky() {
        let grid = bake(&shelter(), Vec3::ZERO).unwrap();
        let up = Vec3::Y;
        let outside = grid.openness(Vec3::new(17.0, 1.0, 17.0), up);
        let under = grid.openness(Vec3::new(0.0, 1.0, 0.0), up);
        let above = grid.openness(Vec3::new(0.0, 7.0, 0.0), up);
        assert!(outside > 0.8, "dehors : {outside}");
        assert!(under < 0.3, "sous le toit : {under}");
        assert!(above > 0.95, "sur le toit : {above}");
        // Sous le bord, un mur tourné vers l'extérieur voit plus de ciel.
        let edge = Vec3::new(7.0, 1.5, 0.0);
        let (toward, away) = (
            grid.openness(edge, Vec3::X),
            grid.openness(edge, Vec3::NEG_X),
        );
        assert!(toward > away + 0.2, "{toward} contre {away}");
    }

    #[test]
    fn the_ground_is_not_darkened_from_below() {
        let mut mesh = Default::default();
        slab(&mut mesh, 20.0, 0.7, true);
        slab(&mut mesh, 20.0, -9.0, true);
        let mesh = CollisionMesh::new(mesh.0, mesh.1);
        let grid = bake(&mesh, Vec3::ZERO).unwrap();
        let ground = grid.openness(Vec3::new(1.0, 0.7, 1.0), Vec3::Y);
        assert!(ground > 0.97, "{ground}");
    }

    #[test]
    fn invisible_volumes_do_not_count() {
        let mut mesh = Default::default();
        slab(&mut mesh, 20.0, 0.0, true);
        slab(&mut mesh, 20.0, 4.0, false);
        let rule = promethee_sim::collision::flags::PLAYER_ONLY;
        let mesh = CollisionMesh::with_flags(mesh.0, mesh.1, vec![0, 0, rule, rule]);
        let grid = bake(&mesh, Vec3::ZERO).unwrap();
        assert!(grid.openness(Vec3::Y, Vec3::Y) > 0.97);
    }
}
