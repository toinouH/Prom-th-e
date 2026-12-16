// SPDX-License-Identifier: MIT
//! Simulation à pas fixe et entités répliquées.
//!
//! - Les événements de jeu du réseau ([`GameEvent`]) attendent dans
//!   [`GameInbox`] ; la simulation les applique dans `FixedUpdate`, au pas
//!   annoncé par le serveur (62,5 Hz avec ORPHEUS).
//! - Rattrapage plafonné : après un gel (fenêtre déplacée, PC à la peine), on
//!   ne rejoue pas plus de [`MAX_CATCH_UP`] pas d'un coup ; on sacrifie des
//!   images, pas la stabilité de la simulation.
//! - Le rendu (`Update`) interpole chaque entité entre ses états reçus, un peu
//!   dans le passé ([`INTERPOLATION_DELAY`] pas), à n'importe quel rythme
//!   d'affichage.
//! - La scène affichée ([`ModelScene`]) réunit le héros de la visionneuse et
//!   les entités, avec le modèle de leur héros (skin de base).
//!
//! Pas encore de prédiction du joueur local ni de dilatation du temps : elles
//! viendront avec l'envoi des commandes (voir l'issue n° 2).

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use bevy::math::{Mat4, Quat, Vec3};
use bevy::prelude::*;
use client_assets::library::Category;
use client_assets::model::{self, ModelMesh};
use client_net::game::{Appearance, EntityId, EntityState, GameEvent, LEGACY_TICK};
use client_render::{ModelInstance, ModelScene, PartMaterial};

use crate::ContentLibrary;
use crate::sandbox::{LocalPlayer, PlayerInput, shown_position};
use crate::viewer::{Orbit, PreviewHero};

/// Pas rejoués au plus en une image.
pub const MAX_CATCH_UP: u32 = 4;
/// Retard de l'interpolation, en pas : de quoi absorber un paquet perdu.
pub const INTERPOLATION_DELAY: f64 = 2.0;
/// États gardés par entité.
pub const HISTORY: usize = 64;
/// Au-delà du dernier état reçu, on prolonge au plus d'un pas, puis on attend.
pub const MAX_EXTRAPOLATION: f64 = 1.0;

/// Événements de jeu reçus, pas encore appliqués par la simulation.
#[derive(Resource, Default)]
pub struct GameInbox(pub Vec<GameEvent>);

/// Entité répliquée depuis le serveur.
#[derive(Component, Debug)]
pub struct NetEntity {
    pub id: EntityId,
    pub appearance: Appearance,
    /// États reçus, par tick croissant.
    pub history: VecDeque<(u32, EntityState)>,
}

impl NetEntity {
    fn record(&mut self, tick: u32, state: EntityState) {
        // Paquets dans le désordre : on insère à sa place, sans doublon.
        let at = self.history.partition_point(|(t, _)| *t < tick);
        if self.history.get(at).is_some_and(|(t, _)| *t == tick) {
            return;
        }
        self.history.insert(at, (tick, state));
        while self.history.len() > HISTORY {
            self.history.pop_front();
        }
    }
}

/// Correspondance entre l'horloge locale et les ticks du serveur.
///
/// On retient le plus petit décalage observé (temps local − tick × pas) :
/// c'est celui des paquets arrivés le plus vite, donc le moins bruité. Il se
/// relâche lentement pour suivre une latence qui augmente.
#[derive(Resource, Debug, Clone, PartialEq)]
pub struct ServerClock {
    pub tick: Duration,
    offset: Option<f64>,
    last_sample: f64,
}

impl Default for ServerClock {
    fn default() -> Self {
        Self {
            tick: LEGACY_TICK,
            offset: None,
            last_sample: 0.0,
        }
    }
}

/// Relâchement du décalage, en secondes par seconde.
const OFFSET_RELAX: f64 = 0.002;

impl ServerClock {
    /// Un état du tick `tick` arrive à l'instant local `now` (secondes).
    pub fn observe(&mut self, tick: u32, now: f64) {
        let sample = now - f64::from(tick) * self.tick.as_secs_f64();
        let relaxed = self
            .offset
            .map(|offset| offset + (now - self.last_sample).max(0.0) * OFFSET_RELAX);
        self.offset = Some(relaxed.map_or(sample, |relaxed| relaxed.min(sample)));
        self.last_sample = now;
    }

    /// Tick (fractionnaire) du serveur à l'instant local `now`.
    pub fn server_tick(&self, now: f64) -> Option<f64> {
        Some((now - self.offset?) / self.tick.as_secs_f64())
    }

    /// Change de pas ; l'ancien décalage ne vaut plus.
    pub fn set_tick(&mut self, tick: Duration) {
        if tick != self.tick {
            self.tick = tick;
            self.offset = None;
        }
    }
}

/// État interpolé au tick `at` ; maintient le dernier état au-delà de
/// [`MAX_EXTRAPOLATION`] pas.
pub fn interpolate(history: &VecDeque<(u32, EntityState)>, at: f64) -> Option<EntityState> {
    let (first_tick, first) = *history.front()?;
    if at <= f64::from(first_tick) {
        return Some(first);
    }
    let after = history.partition_point(|(t, _)| f64::from(*t) <= at);
    if after == history.len() {
        // Plus récent que tout : on prolonge le dernier mouvement, un peu.
        let (last_tick, last) = history[history.len() - 1];
        let Some(&(previous_tick, previous)) = history.get(history.len().wrapping_sub(2)) else {
            return Some(last);
        };
        let ahead = (at - f64::from(last_tick)).min(MAX_EXTRAPOLATION);
        let span = f64::from(last_tick - previous_tick);
        return Some(blend(previous, last, (1.0 + ahead / span) as f32));
    }
    let (before_tick, before) = history[after - 1];
    let (next_tick, next) = history[after];
    let t = (at - f64::from(before_tick)) / f64::from(next_tick - before_tick);
    Some(blend(before, next, t as f32))
}

fn blend(from: EntityState, to: EntityState, t: f32) -> EntityState {
    let a = Vec3::from(from.position);
    let b = Vec3::from(to.position);
    // Lacet par le plus court chemin.
    let mut turn = (to.yaw - from.yaw) % std::f32::consts::TAU;
    if turn > std::f32::consts::PI {
        turn -= std::f32::consts::TAU;
    } else if turn < -std::f32::consts::PI {
        turn += std::f32::consts::TAU;
    }
    EntityState {
        position: a.lerp(b, t).into(),
        yaw: from.yaw + turn * t,
    }
}

/// Matrice d'affichage d'un état.
pub fn transform(state: &EntityState) -> Mat4 {
    Mat4::from_rotation_translation(Quat::from_rotation_y(state.yaw), state.position.into())
}

/// Carte affichée : ses instances, décalées verticalement de `offset`.
#[derive(Resource, Clone)]
pub struct MapScene {
    pub instances: Vec<ModelInstance>,
    /// Pour l'inspection (touche F1) : nom du modèle de chaque instance et
    /// description du matériau de chacune de ses parties.
    pub labels: Vec<Arc<(String, Vec<String>)>>,
    /// Instances de planches de décalques masquées (voir [`is_decal_sheet`]).
    pub hidden_sheets: usize,
    /// Décalage vertical appliqué à toute la carte.
    pub offset: f32,
}

/// Ce que vise un rayon dans la carte.
#[derive(Clone, Debug, PartialEq)]
pub struct MapPick {
    pub distance: f32,
    pub instance: usize,
    pub part: usize,
}

impl MapScene {
    /// Décale toute la carte verticalement de `offset` (au lieu du
    /// décalage actuel).
    pub fn set_offset(&mut self, offset: f32) {
        let delta = offset - self.offset;
        if delta == 0.0 {
            return;
        }
        let shift = Mat4::from_translation(Vec3::new(0.0, delta, 0.0));
        for instance in &mut self.instances {
            instance.transform = shift * instance.transform;
        }
        self.offset = offset;
    }

    /// Partie de la carte la plus proche le long du rayon (force brute avec
    /// rejet par boîte englobante : pour l'inspection, pas pour chaque
    /// image). Les parties masquées sont ignorées.
    pub fn pick(&self, origin: Vec3, direction: Vec3) -> Option<MapPick> {
        let direction = direction.normalize_or_zero();
        let mut best: Option<MapPick> = None;
        for (index, instance) in self.instances.iter().enumerate() {
            let inverse = instance.transform.inverse();
            let o = inverse.transform_point3(origin);
            let d = inverse.transform_vector3(direction);
            let [min, max] = instance.mesh.bounds.map(Vec3::from);
            if !ray_hits_box(o, d, min, max) {
                continue;
            }
            for (part, range) in instance.mesh.parts.iter().enumerate() {
                if instance
                    .materials
                    .as_ref()
                    .and_then(|m| m.get(part))
                    .is_some_and(|m| m.hidden)
                {
                    continue;
                }
                let first = range.first_index as usize;
                let indices = &instance.mesh.indices[first..first + range.index_count as usize];
                for triangle in indices.as_chunks::<3>().0 {
                    let [a, b, c] = triangle.map(|i| {
                        instance.transform.transform_point3(Vec3::from(
                            instance.mesh.vertices[i as usize].position,
                        ))
                    });
                    if let Some(t) = ray_triangle(origin, direction, a, b, c)
                        && best.as_ref().is_none_or(|p| t < p.distance)
                    {
                        best = Some(MapPick {
                            distance: t,
                            instance: index,
                            part,
                        });
                    }
                }
            }
        }
        best
    }

    /// Description lisible d'un résultat de [`MapScene::pick`].
    pub fn describe(&self, pick: &MapPick) -> String {
        let label = &self.labels[pick.instance];
        format!(
            "à {:.1} m : instance {} « {} », partie {} : {}",
            pick.distance,
            pick.instance,
            label.0,
            pick.part,
            label.1.get(pick.part).map_or("?", String::as_str)
        )
    }
}

fn ray_hits_box(origin: Vec3, direction: Vec3, min: Vec3, max: Vec3) -> bool {
    let (mut near, mut far) = (0.0f32, f32::INFINITY);
    for axis in 0..3 {
        let (o, d) = (origin[axis], direction[axis]);
        if d.abs() < 1e-12 {
            if o < min[axis] || o > max[axis] {
                return false;
            }
            continue;
        }
        let (a, b) = ((min[axis] - o) / d, (max[axis] - o) / d);
        near = near.max(a.min(b));
        far = far.min(a.max(b));
        if near > far {
            return false;
        }
    }
    true
}

/// Möller–Trumbore, faces des deux côtés.
fn ray_triangle(origin: Vec3, dir: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let (e1, e2) = (b - a, c - a);
    let p = dir.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let s = origin - a;
    let u = s.dot(p) / det;
    let q = s.cross(e1);
    let v = dir.dot(q) / det;
    let t = e2.dot(q) / det;
    (u >= 0.0 && v >= 0.0 && u + v <= 1.0 && t >= 0.0).then_some(t)
}

/// Parties de carte à ne pas dessiner.
#[derive(Clone, Debug, Default)]
pub struct MapFilter {
    /// Matériaux lus mais sans texture de couleur.
    pub untextured: bool,
    /// Matériaux de ces shaders du jeu.
    pub shaders: Vec<u32>,
    /// Shaders du jeu dont les parties sont des couches superposées
    /// (dessinées après, mélangées selon l'alpha des sommets).
    pub overlays: Vec<u32>,
    /// Masque les planches de décalques (voir [`is_decal_sheet`]).
    pub decal_sheets: bool,
    /// Masque les volumes de collision (surfaces invisibles en jeu).
    pub volumes: bool,
}

/// Règles d'un volume de collision, lisibles.
fn volume_rules(rules: u8) -> String {
    use promethee_sim::collision::flags;
    let names: Vec<&str> = [
        (flags::PLAYER_ONLY, "Player Only"),
        (flags::NO_WALK, "No Walk"),
        (flags::NO_GRAPPLE, "No Grapple"),
    ]
    .into_iter()
    .filter(|(bit, _)| rules & bit != 0)
    .map(|(_, name)| name)
    .collect();
    names.join(", ")
}

/// Une « planche de décalques » : un modèle dont plusieurs parties sont des
/// carrés découpés, tous centrés au même point, chacun sur une autre région
/// de la même texture (le mur des sprays du champ de tir en a 30). Le jeu
/// n'en affiche qu'un par placement, mais l'export de DataTool ne dit pas
/// lequel : dessinés ensemble, ils se superposent en un fouillis.
pub fn is_decal_sheet(mesh: &ModelMesh, cutout: impl Fn(usize) -> bool) -> bool {
    let centers: Vec<Vec3> = mesh
        .parts
        .iter()
        .enumerate()
        .filter(|(part, range)| cutout(*part) && range.index_count > 0)
        .map(|(_, range)| {
            let first = range.first_index as usize;
            let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
            for &i in &mesh.indices[first..first + range.index_count as usize] {
                let p = Vec3::from(mesh.vertices[i as usize].position);
                (lo, hi) = (lo.min(p), hi.max(p));
            }
            (lo + hi) * 0.5
        })
        .collect();
    let extent = (Vec3::from(mesh.bounds[1]) - Vec3::from(mesh.bounds[0])).length();
    centers.len() >= 2
        && centers
            .iter()
            .all(|c| c.distance(centers[0]) <= extent * 0.01)
}

/// Shaders dont les parties sont, par défaut, des couches superposées :
/// aucun. 0x22 et 0x25 l'étaient pour corriger un grain qui venait en fait
/// de la lecture des tableaux de textures ; en couches, ils rendaient des
/// rochers translucides. Le mécanisme reste pour les vrais décalques.
pub const DEFAULT_OVERLAYS: [u32; 0] = [];

impl MapScene {
    pub fn new(scene: client_assets::model::SceneModel, offset: f32, filter: &MapFilter) -> Self {
        let meshes: Vec<Arc<ModelMesh>> = scene.meshes.into_iter().map(Arc::new).collect();
        let textures: Vec<Arc<client_assets::texture::TextureData>> =
            scene.textures.iter().cloned().map(Arc::new).collect();
        // Couleur de chaque matériau ; découpée par son masque d'opacité
        // s'il en a un (décalques), une seule fois par matériau.
        let colors: Vec<Option<(Arc<client_assets::texture::TextureData>, bool)>> = scene
            .materials
            .iter()
            .map(|material| {
                let base = material.base_color?;
                let cut = material.opacity.and_then(|mask| {
                    scene.textures[base]
                        .with_opacity(&scene.textures[mask], material.opacity_channel)
                });
                Some(match cut {
                    Some(cut) => (Arc::new(cut), true),
                    // Un seul canal (BC4) : en gris, pas en rouge.
                    None if scene.textures[base].format == client_assets::texture::Format::Bc4 => {
                        (Arc::new(scene.textures[base].decompressed()), false)
                    }
                    None => (textures[base].clone(), false),
                })
            })
            .collect();
        // Partie sans matériau : gris neutre ; avec texture : blanc × texture.
        let material =
            |index: Option<usize>| match index.and_then(|i| Some((i, scene.materials.get(i)?))) {
                Some((i, material)) => PartMaterial {
                    color: if material.base_color.is_some() {
                        material.tint.unwrap_or([1.0; 3])
                    } else {
                        [0.8; 3]
                    },
                    base_color: colors[i].as_ref().map(|(t, _)| t.clone()),
                    cutout: colors[i].as_ref().is_some_and(|(_, cut)| *cut),
                    second_color: None,
                    hidden: (filter.untextured && material.base_color.is_none())
                        || (filter.volumes && material.volume != 0)
                        || material.shader.is_some_and(|s| filter.shaders.contains(&s)),
                    overlay: material
                        .shader
                        .is_some_and(|s| filter.overlays.contains(&s)),
                    translucent: material.translucent,
                    additive: material.additive,
                },
                None => PartMaterial {
                    color: [0.8; 3],
                    base_color: None,
                    cutout: false,
                    second_color: None,
                    hidden: false,
                    overlay: false,
                    translucent: None,
                    additive: false,
                },
            };
        // Matériaux à deux couches : les deux couleurs rendues compatibles
        // (même tableau de textures), une fois par matériau.
        let layered: Vec<Option<[Arc<client_assets::texture::TextureData>; 2]>> = scene
            .materials
            .iter()
            .map(|material| {
                let (base, layer) = (material.base_color?, material.layer?);
                let (first, second) = match material.layer_mask {
                    // Masque de mélange dans l'alpha de la seconde couche.
                    Some(mask) => client_assets::texture::TextureData::layer_pair_masked(
                        &scene.textures[base],
                        &scene.textures[layer],
                        &scene.textures[mask],
                    ),
                    None => client_assets::texture::TextureData::layer_pair(
                        &scene.textures[base],
                        &scene.textures[layer],
                    ),
                };
                Some([Arc::new(first), Arc::new(second)])
            })
            .collect();
        let mut sheets = vec![false; scene.looks.len()];
        let looks: Vec<(Arc<ModelMesh>, Arc<[PartMaterial]>)> = scene
            .looks
            .iter()
            .zip(&mut sheets)
            .map(|(look, sheet)| {
                let mut materials: Vec<PartMaterial> =
                    look.materials.iter().map(|m| material(*m)).collect();
                let mesh = &meshes[look.mesh];
                // Matériaux à deux couches : mélange au pixel (rendu).
                for (part, slot) in materials.iter_mut().enumerate() {
                    let pair = look
                        .materials
                        .get(part)
                        .copied()
                        .flatten()
                        .and_then(|m| layered[m].clone());
                    if let Some([first, second]) = pair
                        && !slot.cutout
                    {
                        slot.base_color = Some(first);
                        slot.second_color = Some(second);
                    }
                }
                if filter.decal_sheets
                    && is_decal_sheet(mesh, |part| materials.get(part).is_some_and(|m| m.cutout))
                {
                    *sheet = true;
                    for m in materials.iter_mut().filter(|m| m.cutout) {
                        m.hidden = true;
                    }
                }
                (mesh.clone(), materials.into())
            })
            .collect();
        let shift = Mat4::from_translation(Vec3::new(0.0, offset, 0.0));
        let look_labels: Vec<Arc<(String, Vec<String>)>> = scene
            .looks
            .iter()
            .map(|look| {
                let parts = look
                    .materials
                    .iter()
                    .map(|m| match m.and_then(|m| scene.materials.get(m)) {
                        Some(material) if material.volume != 0 => format!(
                            "volume de collision « {} », règles {}",
                            material.name,
                            volume_rules(material.volume)
                        ),
                        Some(material) => format!(
                            "matériau « {} », shader {}, {}",
                            material.name,
                            material
                                .shader
                                .map_or("?".to_owned(), |s| format!("0x{s:X}")),
                            material
                                .base_color
                                .map_or("sans texture de couleur".to_owned(), |t| {
                                    let t = &textures[t];
                                    format!("texture {:?} {}×{}", t.format, t.width, t.height)
                                })
                        ),
                        None => "sans matériau".to_owned(),
                    })
                    .collect();
                Arc::new((look.name.clone(), parts))
            })
            .collect();
        let labels = scene
            .instances
            .iter()
            .map(|(look, _)| look_labels[*look].clone())
            .collect();
        let hidden_sheets = scene
            .instances
            .iter()
            .filter(|(look, _)| sheets[*look])
            .count();
        Self {
            labels,
            hidden_sheets,
            offset,
            instances: scene
                .instances
                .into_iter()
                .map(|(look, transform)| ModelInstance {
                    mesh: looks[look].0.clone(),
                    transform: shift * transform,
                    materials: Some(looks[look].1.clone()),
                })
                .collect(),
        }
    }
}

/// Modèle d'un héros : son maillage et, si le paquet en a, les textures de
/// couleur de ses parties.
#[derive(Clone, Debug)]
pub struct HeroModel {
    pub mesh: Arc<ModelMesh>,
    pub materials: Option<Arc<[PartMaterial]>>,
}

impl HeroModel {
    /// Lit le `model.glb` d'un paquet de héros.
    pub fn from_glb(bytes: &[u8]) -> Result<Self, String> {
        let (mesh, textures) = model::load_glb_textured(bytes).map_err(|e| e.to_string())?;
        let materials = textures.iter().any(Option::is_some).then(|| {
            textures
                .into_iter()
                .map(|texture| PartMaterial {
                    color: [1.0; 3],
                    base_color: texture.map(Arc::new),
                    cutout: false,
                    second_color: None,
                    hidden: false,
                    overlay: false,
                    translucent: None,
                    additive: false,
                })
                .collect()
        });
        Ok(Self {
            mesh: Arc::new(mesh),
            materials,
        })
    }

    /// Sans texture : couleur des sommets.
    #[cfg(test)]
    pub fn untextured(mesh: ModelMesh) -> Self {
        Self {
            mesh: Arc::new(mesh),
            materials: None,
        }
    }

    /// Parties texturées.
    pub fn textured_parts(&self) -> usize {
        self.materials
            .as_ref()
            .map_or(0, |m| m.iter().filter(|p| p.base_color.is_some()).count())
    }

    pub fn instance(&self, transform: Mat4) -> ModelInstance {
        ModelInstance {
            mesh: self.mesh.clone(),
            transform,
            materials: self.materials.clone(),
        }
    }
}

/// Modèles des héros, chargés à la demande depuis `resources/heroes/`.
#[derive(Resource, Default)]
struct HeroMeshes(HashMap<String, Option<HeroModel>>);

/// Étapes de la simulation dans `FixedUpdate`.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum SimulationSet {
    /// Application des événements reçus (et réconciliation du joueur local).
    Events,
}

pub struct SimulationPlugin;

impl Plugin for SimulationPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<GameInbox>()
            .init_resource::<ModelScene>()
            .init_resource::<ServerClock>()
            .init_resource::<HeroMeshes>()
            .insert_resource(Time::<Fixed>::from_duration(LEGACY_TICK))
            .add_systems(Startup, cap_catch_up)
            .add_systems(FixedUpdate, apply_game_events.in_set(SimulationSet::Events))
            .add_systems(Update, (interpolate_entities, build_scene).chain());
    }
}

fn cap_catch_up(mut time: ResMut<Time<Virtual>>, fixed: Res<Time<Fixed>>) {
    time.set_max_delta(fixed.timestep() * MAX_CATCH_UP);
}

#[expect(clippy::too_many_arguments, reason = "système Bevy")]
fn apply_game_events(
    mut commands: Commands,
    mut inbox: ResMut<GameInbox>,
    mut clock: ResMut<ServerClock>,
    mut fixed: ResMut<Time<Fixed>>,
    mut virtual_time: ResMut<Time<Virtual>>,
    real: Res<Time<Real>>,
    mut entities: Query<(Entity, &mut NetEntity)>,
    mut index: Local<HashMap<EntityId, Entity>>,
    mut local: Option<ResMut<LocalPlayer>>,
    (world, mut map): (
        Option<Res<crate::sandbox::MapWorld>>,
        Option<ResMut<MapScene>>,
    ),
) {
    let now = real.elapsed_secs_f64();
    // Entités apparues dans ce lot : créées à la fin, pour que leurs premiers
    // déplacements (dans le même lot) ne soient pas perdus.
    let mut fresh: HashMap<EntityId, NetEntity> = HashMap::new();
    for event in inbox.0.drain(..) {
        match event {
            GameEvent::SimulationRate { tick } => {
                if fixed.timestep() != tick {
                    info!(
                        "simulation : pas de {:.2} ms ({:.1} Hz)",
                        tick.as_secs_f64() * 1000.0,
                        1.0 / tick.as_secs_f64()
                    );
                    fixed.set_timestep(tick);
                    virtual_time.set_max_delta(tick * MAX_CATCH_UP);
                }
                clock.set_tick(tick);
            }
            GameEvent::MapLoad { map } => info!("simulation : map {map:016X}"),
            GameEvent::WorldGeometry { collision } => {
                let same = world
                    .as_ref()
                    .filter(|world| collision != 0 && world.checksum == collision);
                match (&same, &world) {
                    (Some(_), _) => info!(
                        "simulation : le serveur simule dans la collision de la carte \
                         (empreinte {collision:016X}) : prédiction dans la carte"
                    ),
                    (None, Some(world)) if collision != 0 => warn!(
                        "simulation : le serveur a une autre collision ({collision:016X}, \
                         la carte : {:016X}) : sol plat, prédiction corrigée en continu",
                        world.checksum
                    ),
                    (None, _) if collision != 0 => warn!(
                        "simulation : le serveur simule dans une carte ({collision:016X}) \
                         que ce client n'affiche pas : prédiction corrigée en continu"
                    ),
                    _ => info!("simulation : sol plat côté serveur"),
                }
                if let Some(local) = local.as_mut() {
                    local.world = same.map(|world| world.mesh.clone());
                }
                if let (Some(map), Some(world)) = (map.as_mut(), &world) {
                    map.set_offset(if same.is_some() {
                        0.0
                    } else {
                        world.flat_offset
                    });
                }
            }
            GameEvent::EntitySpawned { id, appearance } => {
                if let Some(net) = fresh.get_mut(&id) {
                    net.appearance = appearance;
                } else if let Some(&entity) = index.get(&id) {
                    if let Ok((_, mut net)) = entities.get_mut(entity) {
                        info!(
                            "simulation : entité {id} change d'apparence (héros « {} », skin {:?})",
                            appearance.hero, appearance.skin
                        );
                        net.appearance = appearance;
                    }
                } else {
                    fresh.insert(
                        id,
                        NetEntity {
                            id,
                            appearance,
                            history: VecDeque::new(),
                        },
                    );
                }
            }
            GameEvent::EntityMoved { id, tick, state } => {
                clock.observe(tick, now);
                if let Some(net) = fresh.get_mut(&id) {
                    net.record(tick, state);
                } else if let Some(&entity) = index.get(&id)
                    && let Ok((_, mut net)) = entities.get_mut(entity)
                {
                    net.record(tick, state);
                }
            }
            GameEvent::LocalPlayer {
                id,
                acknowledged,
                state,
            } => {
                if let Some(local) = local.as_mut() {
                    if local.id != Some(id) {
                        info!("simulation : joueur local = entité {id}");
                        local.id = Some(id);
                    }
                    if local.reconcile(acknowledged, &state, fixed.timestep().as_secs_f32()) {
                        debug!("simulation : prédiction corrigée (commande {acknowledged})");
                    }
                }
            }
            GameEvent::EntityDespawned { id } => {
                if fresh.remove(&id).is_none()
                    && let Some(entity) = index.remove(&id)
                {
                    commands.entity(entity).despawn();
                }
            }
        }
    }
    for (id, net) in fresh {
        info!(
            "simulation : entité {} apparue (héros « {} », skin {:?})",
            net.id, net.appearance.hero, net.appearance.skin
        );
        index.insert(id, commands.spawn(net).id());
    }
}

/// Position affichée de chaque entité.
#[derive(Component, Debug, Clone, Copy)]
pub struct Shown(pub EntityState);

fn interpolate_entities(
    mut commands: Commands,
    clock: Res<ServerClock>,
    real: Res<Time<Real>>,
    entities: Query<(Entity, &NetEntity)>,
) {
    let Some(now) = clock.server_tick(real.elapsed_secs_f64()) else {
        return;
    };
    let at = now - INTERPOLATION_DELAY;
    for (entity, net) in &entities {
        if let Some(state) = interpolate(&net.history, at) {
            commands.entity(entity).insert(Shown(state));
        }
    }
}

#[expect(clippy::too_many_arguments, reason = "système Bevy")]
fn build_scene(
    library: Option<Res<ContentLibrary>>,
    preview: Option<Res<PreviewHero>>,
    local: Option<Res<LocalPlayer>>,
    input: Option<Res<PlayerInput>>,
    fixed: Res<Time<Fixed>>,
    mut meshes: ResMut<HeroMeshes>,
    mut scene: ResMut<ModelScene>,
    mut orbit: Option<ResMut<Orbit>>,
    mut ground: Local<Option<Arc<ModelMesh>>>,
    map: Option<Res<MapScene>>,
    entities: Query<(&NetEntity, &Shown)>,
) {
    let mut instances = Vec::new();
    if let Some(map) = &map {
        instances.extend(map.instances.iter().cloned());
    }
    match (&local, &preview) {
        // Bac à sable : le héros du joueur, à sa position prédite, et le sol
        // en damier s'il n'y a pas de carte.
        (Some(local), _) => {
            if map.is_none() {
                let ground = ground.get_or_insert_with(|| Arc::new(ground_grid(40, 1.0)));
                instances.push(ModelInstance::new(ground.clone(), Mat4::IDENTITY));
            }
            if let Some(preview) = &preview {
                let yaw = input
                    .as_ref()
                    .map_or(local.predicted.yaw, |input| input.yaw);
                let position = shown_position(local, fixed.overstep_fraction());
                instances.push(preview.0.instance(Mat4::from_rotation_translation(
                    Quat::from_rotation_y(yaw),
                    position,
                )));
            }
        }
        // Visionneuse : le héros à l'origine.
        (None, Some(preview)) => instances.push(preview.0.instance(Mat4::IDENTITY)),
        (None, None) => {}
    }
    let local_id = local.as_ref().and_then(|local| local.id);
    let mut reach: f32 = 0.0;
    for (net, shown) in &entities {
        if Some(net.id) == local_id {
            continue; // le joueur local est affiché depuis sa prédiction
        }
        let hero = &net.appearance.hero;
        let model = meshes
            .0
            .entry(hero.clone())
            .or_insert_with(|| load_hero(library.as_deref(), hero))
            .clone()
            .or_else(|| preview.as_ref().map(|p| p.0.clone()));
        let Some(model) = model else {
            continue;
        };
        reach = reach.max(Vec3::from(shown.0.position).length() + model.mesh.bounding_sphere().1);
        instances.push(model.instance(transform(&shown.0)));
    }
    // Visionneuse : la caméra recule pour garder les entités dans le cadre.
    if let Some(orbit) = orbit.as_mut()
        && reach > orbit.radius
    {
        orbit.radius = reach;
    }
    if scene.instances.len() != instances.len()
        || scene.instances.iter().zip(&instances).any(|(a, b)| {
            a.transform != b.transform
                || !Arc::ptr_eq(&a.mesh, &b.mesh)
                || match (&a.materials, &b.materials) {
                    (Some(x), Some(y)) => !Arc::ptr_eq(x, y),
                    (None, None) => false,
                    _ => true,
                }
        })
    {
        scene.instances = instances;
    }
}

/// Sol en damier de `tiles` × `tiles` cases de `size` m, centré sur l'origine.
pub fn ground_grid(tiles: u32, size: f32) -> ModelMesh {
    use client_assets::model::Vertex;
    let mut mesh = ModelMesh::default();
    let half = tiles as f32 * size / 2.0;
    for row in 0..tiles {
        for column in 0..tiles {
            let light = (row + column) % 2 == 0;
            let color = if light {
                [0.42, 0.44, 0.47]
            } else {
                [0.34, 0.36, 0.39]
            };
            let x = column as f32 * size - half;
            let z = row as f32 * size - half;
            let first = mesh.vertices.len() as u32;
            for (dx, dz) in [(0.0, 0.0), (0.0, size), (size, size), (size, 0.0)] {
                mesh.vertices.push(Vertex {
                    position: [x + dx, 0.0, z + dz],
                    normal: [0.0, 1.0, 0.0],
                    color,
                    uv: [0.0; 2],
                    weight: 1.0,
                });
            }
            // Face vers le haut, sens antihoraire vu d'au-dessus.
            mesh.indices
                .extend([first, first + 1, first + 2, first, first + 2, first + 3]);
        }
    }
    mesh.bounds = [[-half, 0.0, -half], [half, 0.0, half]];
    mesh.parts = vec![client_assets::model::MeshPart {
        first_index: 0,
        index_count: mesh.indices.len() as u32,
    }];
    mesh
}

fn load_hero(library: Option<&ContentLibrary>, name: &str) -> Option<HeroModel> {
    let package = library?.0.of(Category::Hero).find(|p| p.name == name)?;
    let path = package.file(model::MODEL_FILE);
    match std::fs::read(&path)
        .map_err(|e| e.to_string())
        .and_then(|bytes| HeroModel::from_glb(&bytes))
    {
        Ok(model) => {
            info!("simulation : modèle du héros « {name} » chargé");
            Some(model)
        }
        Err(error) => {
            warn!("simulation : {} illisible : {error}", path.display());
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32, yaw: f32) -> EntityState {
        EntityState {
            position: [x, 0.0, 0.0],
            yaw,
        }
    }

    #[test]
    fn interpolates_between_ticks_and_extrapolates_one_tick_at_most() {
        let history: VecDeque<_> = [(10, at(0.0, 0.0)), (12, at(2.0, 0.0))].into();
        assert_eq!(interpolate(&history, 5.0), Some(at(0.0, 0.0)));
        assert_eq!(interpolate(&history, 11.0), Some(at(1.0, 0.0)));
        assert_eq!(interpolate(&history, 12.5).unwrap().position[0], 2.5);
        // Au-delà d'un pas, on n'invente plus rien.
        assert_eq!(interpolate(&history, 20.0).unwrap().position[0], 3.0);
        assert_eq!(interpolate(&VecDeque::new(), 1.0), None);
    }

    #[test]
    fn yaw_takes_the_short_way_round() {
        let history: VecDeque<_> = [(0, at(0.0, 3.0)), (2, at(0.0, -3.0))].into();
        let middle = interpolate(&history, 1.0).unwrap().yaw;
        // 3 → −3 rad : par π, pas par 0.
        assert!((middle.rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI).abs() < 0.01);
    }

    #[test]
    fn history_is_ordered_deduplicated_and_bounded() {
        let mut entity = NetEntity {
            id: 1,
            appearance: Appearance {
                hero: "mannequin".into(),
                skin: None,
            },
            history: VecDeque::new(),
        };
        for tick in [3, 1, 2, 2, 5] {
            entity.record(tick, at(tick as f32, 0.0));
        }
        let ticks: Vec<u32> = entity.history.iter().map(|(t, _)| *t).collect();
        assert_eq!(ticks, [1, 2, 3, 5]);
        for tick in 10..200 {
            entity.record(tick, at(0.0, 0.0));
        }
        assert_eq!(entity.history.len(), HISTORY);
    }

    #[test]
    fn clock_follows_the_fastest_packets_and_relaxes() {
        let mut clock = ServerClock::default();
        assert_eq!(clock.server_tick(1.0), None);
        // Tick 100 à 2,0 s, puis un paquet en retard de 30 ms.
        clock.observe(100, 2.0);
        clock.observe(101, 2.016 + 0.030);
        let tick = clock.server_tick(2.032).unwrap();
        // Le paquet en retard est ignoré ; seul le relâchement (2 ms/s) décale un peu.
        assert!((tick - 102.0).abs() < 0.01, "{tick}");
        // Changer de pas remet l'horloge à zéro.
        clock.set_tick(Duration::from_millis(8));
        assert_eq!(clock.server_tick(3.0), None);
    }

    /// Bout en bout dans Bevy (sans rendu) : événements → entité → scène interpolée.
    #[test]
    fn replicated_entity_reaches_the_scene() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(SimulationPlugin)
            .insert_resource(PreviewHero(HeroModel::untextured(ModelMesh::default())));
        let mut events = vec![
            GameEvent::SimulationRate {
                tick: Duration::from_millis(8),
            },
            GameEvent::EntitySpawned {
                id: 7,
                appearance: Appearance {
                    hero: "inconnu".into(),
                    skin: Some(3),
                },
            },
        ];
        events.extend((0..=10).map(|tick| GameEvent::EntityMoved {
            id: 7,
            tick,
            state: at(tick as f32 * 0.1, 0.0),
        }));
        app.world_mut().resource_mut::<GameInbox>().0 = events;
        for _ in 0..5 {
            std::thread::sleep(Duration::from_millis(20));
            app.update();
        }
        assert_eq!(
            app.world().resource::<Time<Fixed>>().timestep(),
            Duration::from_millis(8),
            "pas annoncé appliqué"
        );
        let scene = app.world().resource::<ModelScene>();
        assert_eq!(scene.instances.len(), 2, "héros de la visionneuse + entité");
        // Héros inconnu : modèle de la visionneuse à la place ; position
        // interpolée dans le passé, entre les états reçus.
        let x = scene.instances[1].transform.w_axis.x;
        assert!((0.0..=1.1).contains(&x), "x = {x}");
        let net = app
            .world_mut()
            .query::<&NetEntity>()
            .single(app.world())
            .expect("une entité");
        assert_eq!(net.appearance.skin, Some(3), "skin conservé");
        assert_eq!(net.history.len(), 11);
    }

    #[test]
    fn transform_turns_and_places() {
        let matrix = transform(&EntityState {
            position: [1.0, 0.0, 2.0],
            yaw: std::f32::consts::FRAC_PI_2,
        });
        let front = matrix.transform_vector3(Vec3::Z);
        assert!((front - Vec3::X).length() < 1e-6, "{front}");
        assert_eq!(
            matrix.transform_point3(Vec3::ZERO),
            Vec3::new(1.0, 0.0, 2.0)
        );
    }
}

#[cfg(test)]
mod ground_tests {
    use super::*;

    #[test]
    fn ground_faces_up() {
        let grid = ground_grid(2, 1.0);
        assert_eq!(grid.vertices.len(), 16);
        let v = |i: u32| Vec3::from(grid.vertices[i as usize].position);
        for triangle in grid.indices.chunks(3) {
            let normal = (v(triangle[1]) - v(triangle[0])).cross(v(triangle[2]) - v(triangle[0]));
            assert!(normal.y > 0.0, "triangle tourné vers le bas");
        }
    }
}

#[cfg(test)]
mod pick_tests {
    use super::*;
    use client_assets::model::{Look, MeshPart, SceneMaterial, SceneModel, Vertex};

    /// Carrés de demi-côté `half`, centrés en `x`, un par partie.
    fn quads(spec: &[(f32, f32)]) -> ModelMesh {
        let mut mesh = ModelMesh {
            vertices: Vec::new(),
            indices: Vec::new(),
            parts: Vec::new(),
            bounds: [[-10.0, -10.0, 0.0], [10.0, 10.0, 0.0]],
        };
        for &(x, half) in spec {
            let base = mesh.vertices.len() as u32;
            for [u, v] in [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]] {
                mesh.vertices.push(Vertex {
                    position: [x + u * half, v * half, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    color: [1.0; 3],
                    uv: [0.0; 2],
                    weight: 1.0,
                });
            }
            mesh.parts.push(MeshPart {
                first_index: mesh.indices.len() as u32,
                index_count: 6,
            });
            mesh.indices.extend([0, 1, 2, 0, 2, 3].map(|i| base + i));
        }
        mesh
    }

    #[test]
    fn decal_sheets_are_stacked_cutout_quads() {
        // Planche : carrés de tailles diverses, tous centrés à l'origine.
        let sheet = quads(&[(0.0, 1.0), (0.0, 0.4), (0.0, 0.6)]);
        assert!(is_decal_sheet(&sheet, |_| true));
        // Sans découpe : pas des décalques.
        assert!(!is_decal_sheet(&sheet, |_| false));
        // Un seul décalque découpé : rien à choisir.
        assert!(!is_decal_sheet(&sheet, |part| part == 0));
        // Décalques côte à côte : un vrai modèle, gardé.
        let row = quads(&[(-3.0, 1.0), (0.0, 1.0), (3.0, 1.0)]);
        assert!(!is_decal_sheet(&row, |_| true));
    }

    /// Deux carrés verticaux face à −Z, à 2 m et 5 m devant l'origine.
    fn wall_scene() -> MapScene {
        MapScene::new(wall_model(0), 0.0, &MapFilter::default())
    }

    /// Les deux murs de [`wall_scene`], leur matériau avec les règles de
    /// volume `volume`.
    fn wall_model(volume: u8) -> SceneModel {
        let corners = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
        let mesh = ModelMesh {
            vertices: corners
                .iter()
                .map(|&[x, y]| Vertex {
                    position: [x, y, 0.0],
                    normal: [0.0, 0.0, -1.0],
                    color: [1.0; 3],
                    uv: [0.0; 2],
                    weight: 1.0,
                })
                .collect(),
            indices: vec![0, 1, 2, 0, 2, 3],
            parts: vec![MeshPart {
                first_index: 0,
                index_count: 6,
            }],
            bounds: [[-1.0, -1.0, 0.0], [1.0, 1.0, 0.0]],
        };
        SceneModel {
            meshes: vec![mesh],
            looks: vec![Look {
                name: "Models/mur.owmdl".into(),
                mesh: 0,
                materials: vec![Some(0)],
            }],
            materials: vec![SceneMaterial {
                name: "Materials/peinture.owmat".into(),
                base_color: None,
                opacity: None,
                opacity_channel: 0,
                layer: None,
                layer_mask: None,
                translucent: None,
                additive: false,
                tint: None,
                shader: Some(0x21),
                volume,
            }],
            instances: vec![
                (0, Mat4::from_translation(Vec3::new(0.0, 0.0, 5.0))),
                (0, Mat4::from_translation(Vec3::new(0.0, 0.0, 2.0))),
            ],
            ..SceneModel::default()
        }
    }

    #[test]
    fn two_layer_materials_carry_both_layers() {
        use client_assets::texture::{Format, TextureData, testing::solid_dds};
        let texture = |rgb| TextureData::from_dds(&solid_dds(Format::Rgba8Srgb, 4, rgb)).unwrap();
        let shown = |base: [u8; 3], layer: [u8; 3]| {
            let mut model = wall_model(0);
            model.textures = vec![texture(base), texture(layer)];
            model.materials[0].base_color = Some(0);
            model.materials[0].layer = Some(1);
            let map = MapScene::new(model, 0.0, &MapFilter::default());
            let material = &map.instances[0].materials.as_ref().unwrap()[0];
            (
                material.base_color.as_ref().unwrap().level(0)[0],
                material.second_color.as_ref().unwrap().level(0)[0],
            )
        };
        // Sol : neige en première couche, béton en seconde ; les deux
        // gardées, dans l'ordre, pour le mélange au pixel.
        assert_eq!(shown([250, 250, 250], [150, 150, 150]), (250, 150));
    }

    #[test]
    fn map_offset_moves_every_instance_once() {
        let mut map = wall_scene();
        let before: Vec<Vec3> = map
            .instances
            .iter()
            .map(|i| i.transform.w_axis.truncate())
            .collect();
        map.set_offset(-3.0);
        map.set_offset(-3.0);
        map.set_offset(-2.0);
        for (instance, start) in map.instances.iter().zip(before) {
            let now = instance.transform.w_axis.truncate();
            assert!((now - start - Vec3::new(0.0, -2.0, 0.0)).length() < 1e-5);
        }
        assert_eq!(map.offset, -2.0);
    }

    #[test]
    fn collision_volumes_are_hidden_unless_asked() {
        let rules = promethee_sim::collision::flags::PLAYER_ONLY;
        let hidden = MapScene::new(
            wall_model(rules),
            0.0,
            &MapFilter {
                volumes: true,
                ..MapFilter::default()
            },
        );
        assert!(
            hidden.instances[0].materials.as_ref().unwrap()[0].hidden,
            "volume masqué"
        );
        assert_eq!(hidden.pick(Vec3::ZERO, Vec3::Z), None, "F1 le traverse");
        let shown = MapScene::new(wall_model(rules), 0.0, &MapFilter::default());
        let pick = shown.pick(Vec3::ZERO, Vec3::Z).expect("volume visé");
        assert!(shown.describe(&pick).contains("Player Only"));
    }

    #[test]
    fn picks_the_nearest_part_and_describes_it() {
        let map = wall_scene();
        let pick = map.pick(Vec3::ZERO, Vec3::Z).expect("un mur visé");
        assert_eq!(pick.instance, 1);
        assert!((pick.distance - 2.0).abs() < 1e-5);
        let text = map.describe(&pick);
        assert!(
            text.contains("Models/mur.owmdl") && text.contains("shader 0x21"),
            "{text}"
        );
        assert_eq!(map.pick(Vec3::ZERO, -Vec3::Z), None);
        assert_eq!(map.pick(Vec3::new(3.0, 0.0, 0.0), Vec3::Z), None);
    }
}
