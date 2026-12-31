// SPDX-License-Identifier: MIT
//! Simulation à pas fixe et entités répliquées.
//!
//! - Les événements de jeu du réseau ([`GameEvent`]) attendent dans
//!   [`GameInbox`] ; la simulation les applique dans `FixedUpdate`, au pas
//!   annoncé par le serveur (62,5 Hz avec ORPHEUS).
//! - Rattrapage plafonné : après un gel (fenêtre déplacée, PC à la peine), on
//!   ne rejoue pas plus de [`MAX_CATCH_UP`] pas d'un coup ; on sacrifie des
//!   images, pas la stabilité de la simulation.
//! - L'état du jeu (entités répliquées, horloge du serveur, joueur local)
//!   vit dans `client_game::GameWorld`, sans Bevy ; ce module le nourrit
//!   ([`Game`]) et en tire la scène affichée.
//! - La scène affichée ([`ModelScene`]) réunit le héros de la visionneuse et
//!   les entités, avec le modèle de leur héros (skin de base).

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use bevy::math::{Mat4, Quat, Vec3};
use bevy::prelude::*;
use client_assets::fx;
use client_assets::library::{Category, InstalledPackage};
use client_assets::model::{self, ModelMesh};
use client_assets::sounds;
use client_assets::texture::TextureData;
use client_audio::HeroSounds;
use client_game::{Change, GameWorld, shown_crouch, shown_position};
use client_net::game::{EntityId, EntityState, GameEvent, LEGACY_TICK};
use client_render::{
    Lighting, ModelCamera, ModelInstance, ModelScene, PartMaterial, ShadowQuality, Shown,
};
use promethee_sim::arena::BOT_HERO;
use promethee_sim::{MOVE_SPEED, heroes};

use crate::ContentLibrary;
use crate::anim::{Animator, Motion, barrels};
use crate::combat::{self, Combat, fallen};
use crate::effects::{self, Effects};
use crate::fx::AbilityFx;
use crate::gear::{Action, Gear, Status};
use crate::sandbox::{Input, View};
use crate::viewer::{Orbit, PreviewHero};

/// Pas rejoués au plus en une image.
pub const MAX_CATCH_UP: u32 = 4;
/// Événements de jeu reçus, pas encore appliqués par la simulation.
#[derive(Resource, Default)]
pub struct GameInbox(pub Vec<GameEvent>);

/// État du jeu côté client (`client_game`), partagé par la simulation, le
/// bac à sable et la scène.
#[derive(Resource, Debug, Default, Deref, DerefMut)]
pub struct Game(pub GameWorld);

/// Matrice d'affichage d'un état.
pub fn transform(state: &EntityState) -> Mat4 {
    Mat4::from_rotation_translation(Quat::from_rotation_y(state.yaw), state.position.into())
}

/// Carte affichée : ses instances, décalées verticalement de `offset`.
#[derive(Resource, Clone)]
pub struct MapScene {
    /// Instances de la carte, partagées avec la scène de rendu (fixes : la
    /// passe ne les range qu'une fois tant que l'`Arc` ne change pas).
    pub instances: Arc<Vec<ModelInstance>>,
    /// Pour l'inspection (touche F1) : nom du modèle de chaque instance et
    /// description du matériau de chacune de ses parties.
    pub labels: Vec<Arc<(String, Vec<String>)>>,
    /// Instances de planches de décalques masquées (voir [`is_decal_sheet`]).
    pub hidden_sheets: usize,
    /// Décalage vertical appliqué à toute la carte.
    pub offset: f32,
    /// Lumières de la carte, partagées avec la scène de rendu.
    pub lights: Arc<Vec<client_render::MapLight>>,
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
        for instance in Arc::make_mut(&mut self.instances) {
            instance.transform = shift * instance.transform;
        }
        for light in Arc::make_mut(&mut self.lights) {
            light.position.y += delta;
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
    pub fn new(scene: model::SceneModel, offset: f32, filter: &MapFilter) -> Self {
        let meshes: Vec<Arc<ModelMesh>> = scene.meshes.into_iter().map(Arc::new).collect();
        let textures: Vec<Arc<TextureData>> =
            scene.textures.iter().cloned().map(Arc::new).collect();
        // Couleur de chaque matériau ; découpée par son masque d'opacité
        // s'il en a un (décalques), une seule fois par matériau.
        let colors: Vec<Option<(Arc<TextureData>, bool)>> = scene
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
                    occlusion: material.occlusion.and_then(|t| textures.get(t)).cloned(),
                    occlusion_uv1: material.occlusion_uv1,
                    normals: material.normals.and_then(|t| textures.get(t)).cloned(),
                    surface: material.surface.and_then(|t| textures.get(t)).cloned(),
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
                    occlusion: None,
                    occlusion_uv1: false,
                    normals: None,
                    surface: None,
                },
            };
        // Matériaux à deux couches : les deux couleurs rendues compatibles
        // (même tableau de textures), une fois par matériau.
        let layered: Vec<Option<[Arc<TextureData>; 2]>> = scene
            .materials
            .iter()
            .map(|material| {
                let (base, layer) = (material.base_color?, material.layer?);
                let (first, second) =
                    TextureData::layer_pair(&scene.textures[base], &scene.textures[layer]);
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
        let lights = scene
            .lights
            .iter()
            .map(|light| client_render::MapLight {
                position: light.position + Vec3::new(0.0, offset, 0.0),
                rotation: light.rotation,
                radiance: light.radiance,
                cone: light.cone,
                projected: light.projected,
                projection: light.projection.and_then(|t| textures.get(t)).cloned(),
            })
            .collect::<Vec<_>>()
            .into();
        Self {
            labels,
            hidden_sheets,
            offset,
            lights,
            instances: scene
                .instances
                .into_iter()
                .map(|(look, transform)| ModelInstance {
                    shown: Shown::Everywhere,
                    pose: None,
                    mesh: looks[look].0.clone(),
                    transform: shift * transform,
                    materials: Some(looks[look].1.clone()),
                })
                .collect::<Vec<_>>()
                .into(),
        }
    }
}

/// Modèle d'un héros : son maillage et, si le paquet en a, les textures de
/// couleur de ses parties.
#[derive(Clone, Debug)]
pub struct HeroModel {
    pub mesh: Arc<ModelMesh>,
    pub materials: Option<Arc<[PartMaterial]>>,
    pub weapon: Option<Arc<Gear>>,
    /// Une arme dans chaque main.
    pub pair: bool,
    /// Vitesse au sol, en m/s.
    pub pace: f32,
    /// Bras à la première personne.
    pub arms: Option<Arc<Gear>>,
    pub effects: Option<Arc<Effects>>,
    pub sounds: Option<Arc<HeroSounds>>,
}

/// Matériau ordinaire, avec sa texture de couleur.
pub fn material(base_color: Option<Arc<TextureData>>) -> PartMaterial {
    PartMaterial {
        color: [1.0; 3],
        base_color,
        cutout: false,
        second_color: None,
        hidden: false,
        overlay: false,
        translucent: None,
        additive: false,
        occlusion: None,
        occlusion_uv1: false,
        normals: None,
        surface: None,
    }
}

/// Matériaux d'un modèle, d'après la texture de couleur de chaque partie ;
/// `None` : aucune n'en a.
pub fn materials(textures: Vec<Option<TextureData>>) -> Option<Arc<[PartMaterial]>> {
    textures.iter().any(Option::is_some).then(|| {
        textures
            .into_iter()
            .map(|texture| material(texture.map(Arc::new)))
            .collect()
    })
}

impl HeroModel {
    /// Lit un paquet de héros : son corps et, s'il les a, son arme et ses bras
    /// à la première personne (illisibles, ils sont signalés et oubliés).
    pub fn load(package: &InstalledPackage) -> Result<Self, String> {
        let read = |file: &str| {
            let path = package.file(file);
            std::fs::read(&path).map_err(|error| format!("{} : {error}", path.display()))
        };
        // Fichier facultatif : `None` s'il manque ; signalé s'il est illisible.
        fn known<T>(name: &str, file: &str, read: Result<T, String>) -> Option<T> {
            read.map_err(|error| warn!("héros « {name} », {file} : {error}"))
                .ok()
        }
        let listed = |file: &str| package.manifest.entries.iter().any(|e| e.path == file);
        let gear = |file: &str, screens| {
            listed(file).then_some(())?;
            let gear = read(file).and_then(|bytes| Gear::from_glb(&bytes, screens));
            known(&package.name, file, gear).map(Arc::new)
        };
        let image = |file: &str| {
            listed(file).then_some(())?;
            let texture = read(file)
                .and_then(|bytes| TextureData::from_dds(&bytes).map_err(|e| e.to_string()));
            known(&package.name, file, texture)
        };
        let texture = |name: &str| image(&format!("{}/{name}.dds", model::EFFECTS_FOLDER));
        let screens = ["ammo", "ability"].into_iter().filter_map(|name| {
            let [full, empty] = ["full", "empty"].map(|state| texture(&format!("{name}_{state}")));
            Some((name.to_owned(), full?, empty?))
        });
        let sprites = effects::SPRITES;
        let sprites = sprites
            .into_iter()
            .filter_map(|name| Some((name, texture(name)?)));
        let rocket = gear(model::ROCKET_FILE, Vec::new());
        let abilities = listed(fx::FILE).then(|| {
            let text = read(fx::FILE);
            let text = text.and_then(|b| String::from_utf8(b).map_err(|e| e.to_string()));
            let file = text.and_then(|text| fx::FxFile::from_json(&text));
            known(&package.name, fx::FILE, file)
        });
        let abilities = abilities.flatten().map(|file| {
            let image = |name: &str| image(&format!("{}/{name}", fx::FOLDER));
            AbilityFx::new(file.abilities, image)
        });
        let voice = listed(sounds::FILE).then(|| {
            let text = read(sounds::FILE);
            let text = text.and_then(|b| String::from_utf8(b).map_err(|e| e.to_string()));
            let file = text.and_then(|text| sounds::SoundFile::from_json(&text));
            known(&package.name, sounds::FILE, file)
        });
        let voice = voice.flatten().map(|file| {
            let names: BTreeSet<_> = file
                .sounds
                .values()
                .flat_map(sounds::Heard::files)
                .collect();
            let recordings = names.into_iter().filter_map(|name| {
                let path = format!("{}/{name}", sounds::FOLDER);
                listed(&path).then_some(())?;
                Some((
                    name.to_owned(),
                    known(&package.name, &path, read(&path))?.into(),
                ))
            });
            Arc::new(HeroSounds {
                recordings: recordings.collect(),
                file: file.clone(),
            })
        });
        let kit = heroes::kit(&package.name);
        Ok(Self {
            sounds: voice,
            pair: kit.weapon.rounds > 1,
            pace: kit.mover.run_forward,
            weapon: gear(model::WEAPON_FILE, screens.collect()),
            arms: gear(model::ARMS_FILE, Vec::new()),
            effects: Effects::new(sprites.collect(), rocket, abilities).map(Arc::new),
            ..Self::from_glb(&read(model::MODEL_FILE)?)?
        })
    }

    fn from_glb(bytes: &[u8]) -> Result<Self, String> {
        let (mesh, textures) = model::load_glb_textured(bytes).map_err(|e| e.to_string())?;
        Ok(Self {
            mesh: Arc::new(mesh),
            materials: materials(textures),
            sounds: None,
            weapon: None,
            pair: false,
            pace: MOVE_SPEED,
            arms: None,
            effects: None,
        })
    }

    /// Sans texture : couleur des sommets.
    #[cfg(test)]
    pub fn untextured(mesh: ModelMesh) -> Self {
        Self {
            sounds: None,
            mesh: Arc::new(mesh),
            materials: None,
            weapon: None,
            pair: false,
            pace: MOVE_SPEED,
            arms: None,
            effects: None,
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
            shown: Shown::Everywhere,
            pose: None,
            mesh: self.mesh.clone(),
            transform,
            materials: self.materials.clone(),
        }
    }
}

/// Modèle libre livré avec Prométhée, à la place d'un robot du jeu.
const STAND_IN: &str = "mannequin";

/// Modèles des héros, chargés à la demande depuis `resources/heroes/`.
#[derive(Resource, Default)]
struct HeroMeshes(HashMap<String, Option<HeroModel>>);

/// Étapes de la simulation dans `FixedUpdate`.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum SimulationSet {
    /// La caméra suit le joueur (dans `Update`).
    Camera,
    /// Application des événements reçus (et réconciliation du joueur local).
    Events,
}

pub struct SimulationPlugin;

impl Plugin for SimulationPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<GameInbox>()
            .init_resource::<ModelScene>()
            .init_resource::<Game>()
            .init_resource::<HeroMeshes>()
            .insert_resource(Time::<Fixed>::from_duration(LEGACY_TICK))
            .add_systems(Startup, cap_catch_up)
            .add_systems(FixedUpdate, apply_game_events.in_set(SimulationSet::Events))
            // Après la caméra : sinon l'arme en main a une image de retard.
            .add_systems(Update, build_scene.after(SimulationSet::Camera));
    }
}

fn cap_catch_up(mut time: ResMut<Time<Virtual>>, fixed: Res<Time<Fixed>>) {
    time.set_max_delta(fixed.timestep() * MAX_CATCH_UP);
}

fn apply_game_events(
    mut inbox: ResMut<GameInbox>,
    mut game: ResMut<Game>,
    mut fixed: ResMut<Time<Fixed>>,
    mut virtual_time: ResMut<Time<Virtual>>,
    real: Res<Time<Real>>,
    mut combat: Option<ResMut<Combat>>,
    (world, mut map): (
        Option<Res<crate::sandbox::MapWorld>>,
        Option<ResMut<MapScene>>,
    ),
) {
    let now = real.elapsed_secs_f64();
    for event in inbox.0.drain(..) {
        let Some(change) = game.apply(event, now) else {
            continue;
        };
        match change {
            Change::Tick(tick) => {
                info!(
                    "simulation : pas de {:.2} ms ({:.1} Hz)",
                    tick.as_secs_f64() * 1000.0,
                    1.0 / tick.as_secs_f64()
                );
                fixed.set_timestep(tick);
                virtual_time.set_max_delta(tick * MAX_CATCH_UP);
            }
            Change::Map(map) => info!("simulation : map {map:016X}"),
            Change::Geometry { collision } => {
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
                game.local.world = same.map(|world| world.mesh.clone());
                if let (Some(map), Some(world)) = (map.as_mut(), &world) {
                    map.set_offset(if same.is_some() {
                        0.0
                    } else {
                        world.flat_offset
                    });
                }
            }
            Change::Spawned { id, appearance } => info!(
                "simulation : entité {id} apparue (héros « {} », skin {:?})",
                appearance.hero, appearance.skin
            ),
            Change::AppearanceChanged { id, appearance } => info!(
                "simulation : entité {id} change d'apparence (héros « {} », skin {:?})",
                appearance.hero, appearance.skin
            ),
            Change::Despawned { id } => info!("simulation : entité {id} partie"),
            Change::Shot(shot) => {
                if let Some(combat) = &mut combat {
                    combat.judged(&shot, &game, now);
                }
            }
            Change::LocalAssigned { id } => info!("simulation : joueur local = entité {id}"),
            Change::Corrected { acknowledged } => {
                debug!("simulation : prédiction corrigée (commande {acknowledged})");
            }
        }
    }
}

/// Allure de chaque personnage (`None` : celui du joueur). Sans cette
/// ressource (mesures, visionneuse), ils gardent leur pose de référence.
#[derive(Resource, Default)]
pub struct Animators(HashMap<Option<EntityId>, Animator>);

#[expect(clippy::too_many_arguments, reason = "système Bevy")]
fn build_scene(
    library: Option<Res<ContentLibrary>>,
    preview: Option<Res<PreviewHero>>,
    game: Res<Game>,
    sandbox: Option<Res<Input>>,
    (fixed, real): (Res<Time<Fixed>>, Res<Time<Real>>),
    mut meshes: ResMut<HeroMeshes>,
    mut scene: ResMut<ModelScene>,
    mut orbit: Option<ResMut<Orbit>>,
    (mut ground, mut robot): (Local<Option<Arc<ModelMesh>>>, Local<Option<HeroModel>>),
    (map, lighting): (Option<Res<MapScene>>, Option<Res<Lighting>>),
    (view, camera): (Option<Res<View>>, Option<Res<ModelCamera>>),
    mut combat: Option<ResMut<Combat>>,
    mut animators: Option<ResMut<Animators>>,
) {
    let now = real.elapsed_secs_f64();
    let first_person = view.is_some_and(|view| view.first_person());
    let mut instances = Vec::new();
    // Personnage dans sa pose, et son arme s'il en tient une.
    let mut place = |who: Option<EntityId>,
                     model: &HeroModel,
                     transform: Mat4,
                     (motion, status): (Motion, Status),
                     combat: Option<&mut Combat>,
                     instances: &mut Vec<ModelInstance>| {
        let mut instance = model.instance(transform);
        if let (Some(animators), Some(rig)) = (animators.as_mut(), &model.mesh.rig) {
            let animator = animators.0.entry(who).or_default();
            let posed = animator.update(rig, &motion, now);
            let left = posed.left.filter(|_| model.pair);
            let held = posed.weapon.into_iter().chain(left);
            let held: Vec<Mat4> = held.map(|held| transform * held).collect();
            match (&model.weapon, combat) {
                (Some(weapon), combat) => {
                    let action = Action {
                        reload: ("reload_body", motion.reload),
                        shot: motion.shot,
                        status,
                    };
                    for place in &held {
                        instances.extend(weapon.weapon(*place, &action));
                    }
                    if let (Some(combat), Some(muzzle)) = (combat, weapon.muzzle()) {
                        let muzzles = held.iter().map(|place| place.transform_point3(muzzle));
                        combat.aim_from(who, muzzles.collect());
                    }
                }
                (None, Some(combat)) => {
                    instances.extend(held.first().map(|place| combat.rifle(*place)));
                }
                (None, None) => {}
            }
            instance.pose = Some(posed.pose);
        } else if let (Some(animators), Some(full)) = (animators.as_mut(), &model.mesh.armature) {
            let animator = animators.0.entry(who).or_default();
            instance.pose = animator.sway(full, who.unwrap_or(0), now);
            if let Some(combat) = combat {
                let ends = barrels(full).into_iter();
                combat.aim_from(
                    who,
                    ends.map(|end| transform.transform_point3(end)).collect(),
                );
            }
        }
        instances.push(instance);
    };
    // Sans carte : les mêmes listes vides d'une image à l'autre. De nouvelles
    // feraient tout refaire au rendu, qui les compare par adresse.
    match &map {
        Some(map) => {
            if !Arc::ptr_eq(&map.instances, &scene.fixed) {
                scene.fixed = map.instances.clone();
            }
            if !Arc::ptr_eq(&map.lights, &scene.lights) {
                scene.lights = map.lights.clone();
            }
        }
        None => {
            if !scene.fixed.is_empty() {
                scene.fixed = Arc::default();
            }
            if !scene.lights.is_empty() {
                scene.lights = Arc::default();
            }
        }
    }
    // Le joueur local n'est piloté que dans le bac à sable (entrées présentes).
    let local = sandbox.as_ref().map(|input| (&game.local, input));
    match (&local, &preview) {
        // Bac à sable : le héros du joueur, à sa position prédite, et le sol
        // en damier s'il n'y a pas de carte.
        (Some((local, input)), _) => {
            if map.is_none() {
                let ground = ground.get_or_insert_with(|| Arc::new(ground_grid(40, 1.0)));
                instances.push(ModelInstance::new(ground.clone(), Mat4::IDENTITY));
            }
            // À la première personne, on ne voit de soi que son ombre.
            let shadows = lighting.is_some_and(|l| l.shadows != ShadowQuality::Off);
            // Pendant un retour, le jeu cache le corps : il n'en reste que la
            // traînée.
            let shown = (!first_person || shadows) && !local.abilities.rewinding();
            if let Some(preview) = preview.as_ref().filter(|_| shown) {
                let first = instances.len();
                let yaw = input.yaw;
                let position = shown_position(local, fixed.overstep_fraction());
                let transform =
                    Mat4::from_rotation_translation(Quat::from_rotation_y(yaw), position);
                let motion = Motion {
                    position,
                    yaw,
                    pitch: input.pitch,
                    airborne: Some(!local.predicted.grounded),
                    crouch: shown_crouch(local, fixed.overstep_fraction()),
                    pace: preview.0.pace,
                    sprinting: local.sprinting,
                    armed: local.weapon.is_some(),
                    kick: combat.as_ref().map_or(0.0, |combat| combat.kick(now)),
                    reload: combat.as_mut().and_then(|combat| combat.reload(local, now)),
                    shot: combat.as_ref().and_then(|combat| combat.shot(None, now)),
                    cast: combat.as_ref().and_then(|combat| combat.cast(now)),
                };
                let motion = (motion, combat::status(local));
                let combat = combat.as_deref_mut().filter(|_| !first_person);
                place(None, &preview.0, transform, motion, combat, &mut instances);
                if first_person {
                    for own in &mut instances[first..] {
                        own.shown = Shown::Shadow;
                    }
                }
            }
        }
        // Visionneuse : le héros à l'origine.
        (None, Some(preview)) => instances.push(preview.0.instance(Mat4::IDENTITY)),
        (None, None) => {}
    }
    let mut reach: f32 = 0.0;
    for (remote, shown) in game.remotes_at(now) {
        let hero = &remote.appearance.hero;
        let model = meshes
            .0
            .entry(hero.clone())
            .or_insert_with(|| {
                let own = load_hero(library.as_deref(), hero);
                // Le robot du jeu, si le joueur l'a extrait ; sinon le nôtre.
                own.or_else(|| {
                    let known = hero == BOT_HERO;
                    known
                        .then(|| load_hero(library.as_deref(), STAND_IN))
                        .flatten()
                })
            })
            .clone()
            .or_else(|| preview.as_ref().map(|p| p.0.clone()))
            .unwrap_or_else(|| robot.get_or_insert_with(combat::robot).clone());
        let Some(transform) = (match remote.fell {
            Some(at) => fallen(transform(&shown), now - at),
            None => Some(transform(&shown)),
        }) else {
            continue;
        };
        reach = reach.max(Vec3::from(shown.position).length() + model.mesh.bounding_sphere().1);
        // Seules les cibles ont des points de vie, et elles sont sans arme.
        // (Un serveur sans tir n'arme personne.)
        let motion = Motion {
            position: shown.position.into(),
            yaw: shown.yaw,
            crouch: shown.crouch,
            pace: model.pace,
            armed: remote.health.is_none() && game.local.weapon.is_some(),
            shot: combat
                .as_ref()
                .and_then(|combat| combat.shot(Some(remote.id), now)),
            ..default()
        };
        let motion = (motion, Status::FULL);
        let mut combat = combat.as_deref_mut();
        if let Some(combat) = &mut combat {
            combat.dress(Some(remote.id), model.effects.as_ref());
        }
        place(
            Some(remote.id),
            &model,
            transform,
            motion,
            combat,
            &mut instances,
        );
    }
    if let (Some(mut combat), Some(camera)) = (combat, camera) {
        let hero = preview.as_ref().map(|preview| &preview.0);
        let first = instances.len();
        combat.carry(&game, now);
        combat.instances(
            &camera,
            &game.local,
            hero,
            first_person,
            now,
            &mut instances,
        );
        // Arme devant la caméra, balles, impacts : sans ombre.
        for shown in &mut instances[first..] {
            if shown.shown == Shown::Everywhere {
                shown.shown = Shown::View;
            }
        }
    }
    if let Some(animators) = &mut animators {
        let known = |who: &Option<EntityId>| who.is_none_or(|id| game.remotes.contains_key(&id));
        animators.0.retain(|who, _| known(who));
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
                || a.shown != b.shown
                || a.pose != b.pose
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
    use model::Vertex;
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
                    uv1: [0.0; 2],
                    tangent: [0; 4],
                });
            }
            // Face vers le haut, sens antihoraire vu d'au-dessus.
            mesh.indices
                .extend([first, first + 1, first + 2, first, first + 2, first + 3]);
        }
    }
    mesh.bounds = [[-half, 0.0, -half], [half, 0.0, half]];
    mesh.parts = vec![model::MeshPart {
        first_index: 0,
        index_count: mesh.indices.len() as u32,
    }];
    mesh
}

fn load_hero(library: Option<&ContentLibrary>, name: &str) -> Option<HeroModel> {
    let package = library?.0.of(Category::Hero).find(|p| p.name == name)?;
    match HeroModel::load(package) {
        Ok(model) => {
            info!("simulation : modèle du héros « {name} » chargé");
            Some(model)
        }
        Err(error) => {
            warn!("simulation : héros « {name} » illisible : {error}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn at(x: f32, yaw: f32) -> EntityState {
        EntityState {
            position: [x, 0.0, 0.0],
            yaw,
            crouch: 0.0,
        }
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
                appearance: client_net::game::Appearance {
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
        let game = app.world().resource::<Game>();
        let remote = &game.remotes[&7];
        assert_eq!(remote.appearance.skin, Some(3), "skin conservé");
        assert_eq!(remote.history.len(), 11);
    }

    #[test]
    fn transform_turns_and_places() {
        let matrix = transform(&EntityState {
            position: [1.0, 0.0, 2.0],
            yaw: std::f32::consts::FRAC_PI_2,
            crouch: 0.0,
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
    use model::{Look, MeshPart, SceneMaterial, SceneModel, Vertex};

    /// Carrés de demi-côté `half`, centrés en `x`, un par partie.
    fn quads(spec: &[(f32, f32)]) -> ModelMesh {
        let mut mesh = ModelMesh {
            rig: None,
            armature: None,
            screens: Vec::new(),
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
                    uv1: [0.0; 2],
                    tangent: [0; 4],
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
            rig: None,
            armature: None,
            screens: Vec::new(),
            vertices: corners
                .iter()
                .map(|&[x, y]| Vertex {
                    position: [x, y, 0.0],
                    normal: [0.0, 0.0, -1.0],
                    color: [1.0; 3],
                    uv: [0.0; 2],
                    weight: 1.0,
                    uv1: [0.0; 2],
                    tangent: [0; 4],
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
                translucent: None,
                additive: false,
                tint: None,
                shader: Some(0x21),
                volume,
                occlusion: None,
                occlusion_uv1: false,
                normals: None,
                surface: None,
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
