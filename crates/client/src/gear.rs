// SPDX-License-Identifier: MIT
//! Arme d'un héros, et ses bras à la première personne, quand son paquet les a
//! (`weapon.glb`, `arms.glb`). Sinon, `combat` montre un fusil en blocs.

use std::sync::Arc;

use bevy::prelude::*;
use client_assets::model::{self, MeshPart, ModelMesh, Vertex};
use client_assets::skeleton::{Armature, Local};
use client_assets::texture::TextureData;
use client_render::{ModelCamera, ModelInstance, PartMaterial, Pose, Shown};

use crate::anim::{Cast, Firing, LEFT_POINT, WEAPON_POINT, blend, presence, recoil};
use crate::sim;

/// Bout du canon et origine (modèle de l'arme), regard (modèle des bras) : un
/// point 40 cm devant l'œil, porté par l'os de l'œil.
const ORIGIN_POINT: &str = "hardpoint_0004";
const MUZZLE_POINT: &str = "hardpoint_0006";
const EYE_POINT: &str = "hardpoint_000F";

/// Un modèle animé qui n'est pas un personnage.
#[derive(Clone, Debug)]
pub struct Gear {
    mesh: Arc<ModelMesh>,
    materials: Option<Arc<[PartMaterial]>>,
    /// Pose à l'arrêt, faite une fois.
    idle: Option<Arc<Pose>>,
    screens: Vec<Screen>,
}

/// Écran d'une arme : un maillage par niveau, déjà découpé entre sa partie
/// pleine et sa partie vide.
#[derive(Clone, Debug)]
struct Screen {
    ammo: bool,
    levels: Vec<Arc<ModelMesh>>,
    materials: Arc<[PartMaterial]>,
}

/// Un écran éclaire : il est plus vif que la surface qui le porte.
const SCREEN_LIGHT: f32 = 2.0;
/// Niveaux d'un écran, de vide à plein.
const LEVELS: usize = 32;

/// Textures d'un écran : son nom, plein, vide.
pub type ScreenTextures = (String, TextureData, TextureData);

/// État montré par une arme : ce qui reste, de 0 à 1.
#[derive(Clone, Copy, Debug)]
pub struct Status {
    pub ammo: f32,
    pub ability: f32,
}

impl Status {
    /// Celui des autres joueurs, que le serveur ne transmet pas.
    pub const FULL: Self = Self {
        ammo: 1.0,
        ability: 1.0,
    };
}

/// Ce que fait une arme à cette image.
#[derive(Clone, Copy, Debug)]
pub struct Action {
    /// Animation du rechargement, et son avancée.
    pub reload: (&'static str, Option<f32>),
    pub shot: Option<Firing>,
    pub status: Status,
}

impl Gear {
    /// `screens` : textures des écrans, si c'est une arme.
    pub fn from_glb(bytes: &[u8], screens: Vec<ScreenTextures>) -> Result<Self, String> {
        let (mesh, textures) = model::load_glb_gear(bytes).map_err(|e| e.to_string())?;
        let mut gear = Self {
            mesh: Arc::new(mesh),
            materials: sim::materials(textures),
            idle: None,
            screens: Vec::new(),
        };
        gear.idle = gear.pose(Some(("idle", 0.0)), None);
        gear.light(screens);
        Ok(gear)
    }

    fn armature(&self) -> Option<&Armature> {
        self.mesh.armature.as_deref()
    }

    /// Remplace les écrans du modèle par des écrans qui se vident.
    fn light(&mut self, textures: Vec<ScreenTextures>) {
        let mut hidden: Vec<PartMaterial> =
            self.materials.iter().flat_map(|m| m.to_vec()).collect();
        for (name, full, empty) in textures {
            let part = self.mesh.screens.iter().find(|(_, screen)| *screen == name);
            let Some(&(part, _)) = part else { continue };
            let range = filled(&full, &empty);
            let level = |index: usize| {
                let level = index as f32 / LEVELS as f32;
                Arc::new(split(
                    &self.mesh,
                    part,
                    range.1 + (range.0 - range.1) * level,
                ))
            };
            self.screens.push(Screen {
                ammo: name == "ammo",
                levels: (0..=LEVELS).map(level).collect(),
                materials: [full, empty]
                    .map(|texture| PartMaterial {
                        color: [SCREEN_LIGHT; 3],
                        ..sim::material(Some(Arc::new(texture)))
                    })
                    .into(),
            });
            if let Some(material) = hidden.get_mut(part) {
                material.hidden = true;
            }
        }
        if !self.screens.is_empty() {
            self.materials = Some(hidden.into());
        }
    }

    /// Pose d'une animation (sinon l'arrêt), avec le recul d'un tir.
    fn pose(&self, clip: Option<(&str, f32)>, shot: Option<Firing>) -> Option<Arc<Pose>> {
        let armature = self.armature()?;
        let (clip, part) = clip.unwrap_or(("idle", 0.0));
        let mut pose = blend(armature, &[(armature.clips.get(clip)?, part, 1.0)]);
        recoil(armature, &mut pose, shot);
        // Une arme est placée par la main qui la tient : certaines de ses
        // animations la placent aussi par rapport aux pieds du héros.
        let mut held = armature.points.get(ORIGIN_POINT).map(|(bone, _)| *bone);
        while let Some(bone) = held {
            pose[bone] = armature.bones[bone].rest;
            held = armature.bones[bone].parent;
        }
        Some(armature.moves(&armature.globals(&pose)).into())
    }

    fn instance(&self, transform: Mat4, pose: Option<Arc<Pose>>) -> ModelInstance {
        ModelInstance {
            shown: Shown::Everywhere,
            pose,
            mesh: self.mesh.clone(),
            transform,
            materials: self.materials.clone(),
        }
    }

    /// L'arme, posée en `place`, et ses écrans.
    pub fn weapon(&self, place: Mat4, action: &Action) -> Vec<ModelInstance> {
        let reload = action.reload.1.map(|part| (action.reload.0, part));
        let moving = reload.is_some() || action.shot.is_some();
        let pose = moving.then(|| self.pose(reload, action.shot)).flatten();
        let pose = pose.or_else(|| self.idle.clone());
        let mut shown = vec![self.instance(place, pose.clone())];
        shown.extend(self.screens.iter().map(|screen| {
            let level = if screen.ammo {
                action.status.ammo
            } else {
                action.status.ability
            };
            let level = (level.clamp(0.0, 1.0) * LEVELS as f32).round() as usize;
            ModelInstance {
                shown: Shown::Everywhere,
                pose: pose.clone(),
                mesh: screen.levels[level].clone(),
                transform: place,
                materials: Some(screen.materials.clone()),
            }
        }));
        shown
    }

    /// Bout du canon, dans le repère de l'arme.
    pub fn muzzle(&self) -> Option<Vec3> {
        let (bones, rest) = self.rest()?;
        Some(bones.point(&rest, MUZZLE_POINT)?.w_axis.truncate())
    }

    /// Projectile en vol, dans son animation d'arrêt jouée en boucle.
    pub fn flying(&self, place: Mat4, time: f64) -> ModelInstance {
        let length = self
            .armature()
            .and_then(|a| Some(a.clips.get("idle")?.duration()));
        let part = length.map(|length| (time / f64::from(length)).fract() as f32);
        self.instance(
            place,
            part.and_then(|part| self.pose(Some(("idle", part)), None)),
        )
    }

    fn rest(&self) -> Option<(&Armature, Vec<Mat4>)> {
        let armature = self.armature()?;
        let rest: Vec<Local> = armature.bones.iter().map(|bone| bone.rest).collect();
        Some((armature, armature.globals(&rest)))
    }
}

/// Hauteurs (V de la texture) entre lesquelles un écran plein et un écran vide
/// diffèrent.
fn filled(full: &TextureData, empty: &TextureData) -> (f32, f32) {
    let row = full.width as usize * 4;
    let rows = full.level(0).chunks(row).zip(empty.level(0).chunks(row));
    let lit = rows.enumerate().filter(|(_, (full, empty))| {
        let brighter = |(a, b): (&u8, &u8)| a.abs_diff(*b) > 16;
        full.iter().zip(*empty).any(brighter)
    });
    let lit: Vec<usize> = lit.map(|(index, _)| index).collect();
    let height = full.height as f32;
    match (lit.first(), lit.last()) {
        (Some(first), Some(last)) => (*first as f32 / height, (last + 1) as f32 / height),
        _ => (0.0, 1.0),
    }
}

/// Partie `part` du modèle, coupée à la hauteur `line` de sa texture : ce qui
/// est dessous, puis ce qui est dessus.
fn split(mesh: &ModelMesh, part: usize, line: f32) -> ModelMesh {
    let range = mesh.parts[part].first_index as usize;
    let range = range..range + mesh.parts[part].index_count as usize;
    let mut cut = ModelMesh {
        bounds: mesh.bounds,
        armature: mesh.armature.clone(),
        ..default()
    };
    for side in [1.0f32, -1.0] {
        let first_index = cut.indices.len() as u32;
        for triangle in mesh.indices[range.clone()].as_chunks::<3>().0 {
            let corners = [0, 1, 2].map(|k| mesh.vertices[triangle[k] as usize]);
            let inside = |v: &Vertex| (v.uv[1] - line) * side;
            let first = cut.vertices.len() as u32;
            for k in 0..3 {
                let (a, b) = (&corners[k], &corners[(k + 1) % 3]);
                let (from, to) = (inside(a), inside(b));
                if from >= 0.0 {
                    cut.vertices.push(*a);
                }
                if from * to < 0.0 {
                    cut.vertices.push(between(a, b, from / (from - to)));
                }
            }
            let count = cut.vertices.len() as u32 - first;
            for k in 2..count {
                cut.indices.extend([first, first + k - 1, first + k]);
            }
        }
        // Une partie vide garde un triangle plat, invisible.
        if cut.indices.len() as u32 == first_index {
            let first = mesh.vertices[mesh.indices[range.start] as usize];
            cut.vertices.push(first);
            cut.indices.extend([cut.vertices.len() as u32 - 1; 3]);
        }
        cut.parts.push(MeshPart {
            first_index,
            index_count: cut.indices.len() as u32 - first_index,
        });
    }
    cut
}

/// Point d'une arête ; les os sont ceux de `a`.
fn between(a: &Vertex, b: &Vertex, t: f32) -> Vertex {
    fn mix<const N: usize>(a: [f32; N], b: [f32; N], t: f32) -> [f32; N] {
        std::array::from_fn(|k| a[k] + (b[k] - a[k]) * t)
    }
    Vertex {
        position: mix(a.position, b.position, t),
        normal: mix(a.normal, b.normal, t),
        color: mix(a.color, b.color, t),
        uv: mix(a.uv, b.uv, t),
        ..*a
    }
}

/// Ce que font les bras à cette image ; chaque part va de 0 à 1.
#[derive(Clone, Copy, Debug)]
pub struct Hands {
    pub moving: f32,
    pub sprint: f32,
    pub kick: f32,
    pub reload: Option<f32>,
    pub shot: Option<Firing>,
    pub cast: Option<Cast>,
    pub status: Status,
}

/// Champ de vision vertical des mains et de l'arme, en degrés : `m_4B75D84E`
/// de `STUFirstPersonComponent`, le même pour Tracer et Soldat 76.
const HAND_FOV: f32 = 50.0;

/// Agrandissement des mains et de l'arme par rapport au décor.
pub fn hand_zoom(camera: &ModelCamera) -> f32 {
    (camera.fov_y * 0.5).tan() / (HAND_FOV.to_radians() * 0.5).tan()
}

/// Bras et arme devant la caméra (`pair` : une dans chaque main), et bouts des
/// canons dans le repère de la vue. `None` : modèles incomplets.
pub fn first_person(
    (arms, weapon, pair): (&Gear, &Gear, bool),
    camera: &ModelCamera,
    view: Quat,
    hands: Hands,
    now: f64,
) -> Option<(Vec<ModelInstance>, Vec<Vec3>)> {
    let armature = arms.armature()?;
    let cast = hands.cast.and_then(|cast| cast.whole(armature));
    let cast_weight = cast.map_or(0.0, |(.., weight)| weight);
    let action = hands.reload.map_or(0.0, presence) * (1.0 - cast_weight);
    let free = 1.0 - action - cast_weight;
    let shares = [
        ("idle", (1.0 - hands.moving) * (1.0 - hands.sprint)),
        ("run", hands.moving * (1.0 - hands.sprint)),
        ("sprint", hands.sprint),
    ];
    let looped = shares.into_iter().filter_map(|(name, weight)| {
        let clip = armature.clips.get(name)?;
        let part = (now / f64::from(clip.duration())).fract() as f32;
        Some((clip, part, weight * free))
    });
    let mut shares: Vec<_> = looped.chain(cast).collect();
    if let (Some(part), Some(clip)) = (hands.reload, armature.clips.get("reload")) {
        shares.push((clip, part, action));
    }
    shares.retain(|(_, _, weight)| *weight > 1e-3);
    let mut pose = blend(armature, &shares);
    // L'œil des bras est mis à la place de la caméra, qu'un tir ne bouge pas :
    // celui de Tracer recule tout, l'œil compris.
    let ahead = armature.points.get(EYE_POINT)?.0;
    let eye_bone = armature.bones[ahead].parent.unwrap_or(ahead);
    let eye = armature.globals(&pose)[eye_bone].w_axis.truncate();
    if let Some(cast) = hands.cast {
        cast.over(armature, &mut pose);
    }
    let animated = recoil(armature, &mut pose, hands.shot);
    let kick = if animated { 0.0 } else { hands.kick };
    let globals = armature.globals(&pose);
    let back = Vec3::new(0.0, 0.0, -0.03 * kick);
    let recoil = Quat::from_rotation_x(-0.012 * kick);
    let local = Mat4::from_rotation_translation(recoil, back) * Mat4::from_translation(-eye);
    let place = Mat4::from_rotation_translation(view, camera.eye) * local;

    // Ce qui part du canon est dans le décor : à l'endroit où on voit le canon.
    let zoom = hand_zoom(camera);
    let seen = Vec3::new(zoom, zoom, 1.0);
    let muzzle = weapon.muzzle()?;
    let (mut shown, mut muzzles) = (Vec::new(), Vec::new());
    let sides = [(WEAPON_POINT, "reload"), (LEFT_POINT, "reload_left")];
    for (point, reload) in sides.into_iter().take(if pair { 2 } else { 1 }) {
        let held = armature.point(&globals, point)?;
        let action = Action {
            reload: (reload, hands.reload),
            shot: hands.shot,
            status: hands.status,
        };
        shown.extend(weapon.weapon(place * held, &action));
        muzzles.push((local * held).transform_point3(muzzle) * seen);
    }
    shown.push(arms.instance(place, Some(armature.moves(&globals).into())));
    for shown in &mut shown {
        shown.shown = Shown::Held(zoom);
    }
    Some((shown, muzzles))
}

#[cfg(test)]
mod tests {
    use super::*;
    use client_assets::skeleton::{Bone, Points, Tracks};

    /// L'animation d'une arme bouge ses pièces, jamais l'arme entière.
    #[test]
    fn a_weapon_stays_in_the_hand() {
        let bone = |parent| Bone {
            parent,
            base: Mat4::IDENTITY,
            rest: Local {
                place: Vec3::ZERO,
                turn: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
            segment: 0,
        };
        let moved = |by: Vec3| Tracks {
            places: vec![(0.0, by), (1.0, by)],
            ..default()
        };
        let clips = [(
            "reload_body".to_owned(),
            vec![moved(Vec3::Y * 1.3), moved(Vec3::X)],
        )];
        let points = Points::from([(ORIGIN_POINT.to_owned(), (0, Mat4::IDENTITY))]);
        let mesh = ModelMesh {
            armature: Armature::new(vec![bone(None), bone(Some(0))], clips.into(), points)
                .map(Arc::new),
            ..default()
        };
        let gear = Gear {
            mesh: Arc::new(mesh),
            materials: None,
            idle: None,
            screens: Vec::new(),
        };
        let shown = |part| {
            let action = Action {
                reload: ("reload_body", part),
                shot: None,
                status: Status::FULL,
            };
            gear.weapon(Mat4::IDENTITY, &action)[0].pose.clone()
        };
        let pose = shown(Some(0.5)).expect("animation");
        assert_eq!(pose[0], Mat4::IDENTITY);
        assert_eq!(pose[1].w_axis.truncate(), Vec3::X);
        assert!(shown(None).is_none());
    }

    /// Un écran coupé garde sa surface, partagée au bon endroit.
    #[test]
    fn a_screen_is_split_between_full_and_empty() {
        let corner = |x: f32, y: f32| Vertex {
            position: [x, y, 0.0],
            normal: [0.0, 0.0, 1.0],
            color: [1.0; 3],
            uv: [x, 1.0 - y],
            weight: 1.0,
            uv1: [0.0; 2],
            tangent: [0; 4],
        };
        let mesh = ModelMesh {
            vertices: vec![
                corner(0.0, 0.0),
                corner(1.0, 0.0),
                corner(1.0, 1.0),
                corner(0.0, 1.0),
            ],
            indices: vec![0, 1, 2, 0, 2, 3],
            parts: vec![MeshPart {
                first_index: 0,
                index_count: 6,
            }],
            ..default()
        };
        for (line, full) in [(0.75, 0.25), (0.0, 1.0), (1.0, 0.0)] {
            let cut = split(&mesh, 0, line);
            let area = |part: &MeshPart| -> f32 {
                let first = part.first_index as usize;
                let indices = &cut.indices[first..first + part.index_count as usize];
                let at = |index: u32| Vec3::from(cut.vertices[index as usize].position);
                let triangles = indices.as_chunks::<3>().0.iter();
                triangles
                    .map(|t| (at(t[1]) - at(t[0])).cross(at(t[2]) - at(t[0])).z * 0.5)
                    .sum()
            };
            let [low, high] = [0, 1].map(|part| area(&cut.parts[part]));
            assert!((low - full).abs() < 1e-5, "{line} : {low}");
            assert!((low + high - 1.0).abs() < 1e-5);
        }
    }

    #[test]
    fn the_filled_range_is_where_the_images_differ() {
        let image = |rows: [u8; 4]| TextureData {
            format: client_assets::texture::Format::Rgba8Srgb,
            width: 1,
            height: 4,
            mips: 1,
            data: rows.into_iter().flat_map(|value| [value; 4]).collect(),
        };
        let (full, empty) = (image([9, 200, 200, 9]), image([9, 20, 20, 9]));
        assert_eq!(filled(&full, &empty), (0.25, 0.75));
    }
}
