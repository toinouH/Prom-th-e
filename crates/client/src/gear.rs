// SPDX-License-Identifier: MIT
//! Arme d'un héros, et ses bras à la première personne, quand son paquet les a
//! (`weapon.glb`, `arms.glb`). Sinon, `combat` montre un fusil en blocs.

use std::sync::Arc;

use bevy::prelude::*;
use client_assets::model::{self, ModelMesh};
use client_assets::skeleton::{Armature, Local};
use client_render::{ModelCamera, ModelInstance, PartMaterial, Pose};

use crate::anim::{WEAPON_POINT, blend, presence};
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
}

impl Gear {
    pub fn from_glb(bytes: &[u8]) -> Result<Self, String> {
        let (mesh, textures) = model::load_glb_gear(bytes).map_err(|e| e.to_string())?;
        let mut gear = Self {
            mesh: Arc::new(mesh),
            materials: sim::materials(textures),
            idle: None,
        };
        gear.idle = gear.pose("idle", 0.0);
        Ok(gear)
    }

    fn armature(&self) -> Option<&Armature> {
        self.mesh.armature.as_ref()
    }

    fn pose(&self, clip: &str, part: f32) -> Option<Arc<Pose>> {
        let armature = self.armature()?;
        let mut pose = blend(armature, &[(armature.clips.get(clip)?, part, 1.0)]);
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
            pose,
            mesh: self.mesh.clone(),
            transform,
            materials: self.materials.clone(),
        }
    }

    /// L'arme, posée en `place` ; `clip` : son rechargement, et son avancée.
    pub fn weapon(&self, place: Mat4, clip: &str, reload: Option<f32>) -> ModelInstance {
        let pose = reload.and_then(|part| self.pose(clip, part));
        self.instance(place, pose.or_else(|| self.idle.clone()))
    }

    fn rest(&self) -> Option<(&Armature, Vec<Mat4>)> {
        let armature = self.armature()?;
        let rest: Vec<Local> = armature.bones.iter().map(|bone| bone.rest).collect();
        Some((armature, armature.globals(&rest)))
    }
}

/// Ce que font les bras à cette image ; chaque part va de 0 à 1.
#[derive(Clone, Copy, Debug, Default)]
pub struct Hands {
    pub moving: f32,
    pub sprint: f32,
    pub kick: f32,
    pub reload: Option<f32>,
}

/// Bras et arme devant la caméra, et bout du canon dans le repère de la vue.
/// `None` : modèles incomplets.
pub fn first_person(
    (arms, weapon): (&Gear, &Gear),
    camera: &ModelCamera,
    view: Quat,
    hands: Hands,
    now: f64,
) -> Option<([ModelInstance; 2], Vec3)> {
    let armature = arms.armature()?;
    let action = hands.reload.map_or(0.0, presence);
    let shares = [
        ("idle", (1.0 - hands.moving) * (1.0 - hands.sprint)),
        ("run", hands.moving * (1.0 - hands.sprint)),
        ("sprint", hands.sprint),
    ];
    let looped = shares.into_iter().filter_map(|(name, weight)| {
        let clip = armature.clips.get(name)?;
        let part = (now / f64::from(clip.duration())).fract() as f32;
        Some((clip, part, weight * (1.0 - action)))
    });
    let mut shares: Vec<_> = looped.collect();
    if let (Some(part), Some(clip)) = (hands.reload, armature.clips.get("reload")) {
        shares.push((clip, part, action));
    }
    shares.retain(|(_, _, weight)| *weight > 1e-3);
    let globals = armature.globals(&blend(armature, &shares));
    let held = armature.point(&globals, WEAPON_POINT)?;

    // L'œil des bras, à l'arrêt, est mis à la place de la caméra.
    let idle = blend(armature, &[(armature.clips.get("idle")?, 0.0, 1.0)]);
    let ahead = armature.points.get(EYE_POINT)?.0;
    let eye_bone = armature.bones[ahead].parent.unwrap_or(ahead);
    let eye = armature.globals(&idle)[eye_bone].w_axis.truncate();
    let back = Vec3::new(0.0, 0.0, -0.03 * hands.kick);
    let recoil = Quat::from_rotation_x(-0.012 * hands.kick);
    let local = Mat4::from_rotation_translation(recoil, back) * Mat4::from_translation(-eye);
    let place = Mat4::from_rotation_translation(view, camera.eye) * local;

    let (bones, rest) = weapon.rest()?;
    let muzzle = bones.point(&rest, MUZZLE_POINT)?.w_axis.truncate();
    Some((
        [
            arms.instance(place, Some(armature.moves(&globals).into())),
            weapon.weapon(place * held, "reload", hands.reload),
        ],
        (local * held).transform_point3(muzzle),
    ))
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
            armature: Armature::new(vec![bone(None), bone(Some(0))], clips.into(), points),
            ..default()
        };
        let gear = Gear {
            mesh: Arc::new(mesh),
            materials: None,
            idle: None,
        };
        let shown = gear.weapon(Mat4::IDENTITY, "reload_body", Some(0.5));
        let pose = shown.pose.expect("animation");
        assert_eq!(pose[0], Mat4::IDENTITY);
        assert_eq!(pose[1].w_axis.truncate(), Vec3::X);
        assert!(
            gear.weapon(Mat4::IDENTITY, "reload_body", None)
                .pose
                .is_none()
        );
    }
}
