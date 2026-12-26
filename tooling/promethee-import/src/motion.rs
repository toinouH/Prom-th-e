// SPDX-License-Identifier: MIT
//! Pose d'un modèle dans une animation, et description de son mouvement :
//! les fichiers de DataTool n'ont que des numéros, c'est leur contenu qui dit
//! s'il s'agit d'une course, d'une visée ou d'un rechargement.

use std::collections::HashMap;

use client_assets::rig::{ARM, HEAD, Joint, LEG, PELVIS, Rig};
use glam::{Mat4, Quat, Vec3};

use crate::owanimclip::{BoneTracks, Clip};
use crate::owmdl::Model;

/// Un pied à moins de cette hauteur de son plus bas est posé, en mètres.
const PLANTED: f32 = 0.025;

/// Modèle joué dans une animation.
pub struct Player<'a> {
    model: &'a Model,
    tracks: Vec<Option<&'a BoneTracks>>,
}

impl<'a> Player<'a> {
    pub fn new(model: &'a Model, clip: &'a Clip) -> Self {
        let by_name: HashMap<&str, &BoneTracks> =
            clip.bones.iter().map(|b| (b.name.as_str(), b)).collect();
        let tracks = model
            .bones
            .iter()
            .map(|bone| by_name.get(bone.name.as_str()).copied())
            .collect();
        Self { model, tracks }
    }

    /// Place de chaque os à l'image `frame`, relative à son parent.
    pub fn local(&self, frame: f32) -> Vec<(Vec3, Quat, Vec3)> {
        let bones = self.model.bones.iter().zip(&self.tracks);
        bones
            .map(|(bone, tracks)| {
                let (mut place, mut turn, mut scale) =
                    (bone.translation, bone.rotation.normalize(), bone.scale);
                if let Some(tracks) = tracks {
                    place = sample(&tracks.positions, frame, Vec3::lerp).unwrap_or(place);
                    turn = sample(&tracks.rotations, frame, Quat::slerp).unwrap_or(turn);
                    scale = sample(&tracks.scales, frame, Vec3::lerp).unwrap_or(scale);
                }
                (place, turn, scale)
            })
            .collect()
    }

    /// Place de chaque os à l'image `frame`, repère du modèle.
    pub fn world(&self, frame: f32) -> Vec<Mat4> {
        world(self.model, &self.local(frame))
    }
}

/// Repère du modèle, d'après les places relatives aux parents.
pub fn world(model: &Model, local: &[(Vec3, Quat, Vec3)]) -> Vec<Mat4> {
    let own: Vec<Mat4> = local
        .iter()
        .map(|(place, turn, scale)| Mat4::from_scale_rotation_translation(*scale, *turn, *place))
        .collect();
    (0..own.len())
        .map(|index| {
            let (mut matrix, mut at) = (own[index], index);
            // Au plus autant de parents que d'os : une boucle est coupée.
            for _ in 0..own.len() {
                let Some(parent) = model.bones[at].parent else {
                    break;
                };
                matrix = own[parent] * matrix;
                at = parent;
            }
            matrix
        })
        .collect()
}

/// Valeur entre deux clés ; la première ou la dernière au-delà.
fn sample<T: Copy>(keys: &[(u32, T)], frame: f32, mix: impl Fn(T, T, f32) -> T) -> Option<T> {
    let after = keys.partition_point(|(at, _)| (*at as f32) <= frame);
    match (after.checked_sub(1).map(|i| keys[i]), keys.get(after)) {
        (Some((a, from)), Some(&(b, to))) => {
            Some(mix(from, to, (frame - a as f32) / (b - a) as f32))
        }
        (Some((_, value)), None) => Some(value),
        (None, first) => first.map(|(_, value)| *value),
    }
}

/// Points d'attache utiles au repérage : celui de l'arme tenue en main.
const WEAPON_POINT: &str = "hardpoint_000A";

/// Place relative d'un point d'attache par rapport à son os (le fichier la
/// donne dans le repère du modèle, en pose de référence).
pub fn attachment(model: &Model, name: &str) -> Option<(usize, Mat4)> {
    let point = model.hardpoints.iter().find(|point| point.name == name)?;
    let bone = model
        .bones
        .iter()
        .position(|bone| bone.name == point.bone)?;
    let rest = world(model, &rest(model));
    let place = Mat4::from_rotation_translation(point.rotation.normalize(), point.position);
    Some((bone, rest[bone].inverse() * place))
}

fn rest(model: &Model) -> Vec<(Vec3, Quat, Vec3)> {
    let bones = model.bones.iter();
    bones
        .map(|b| (b.translation, b.rotation.normalize(), b.scale))
        .collect()
}

/// Mouvement du point d'attache de l'arme : place moyenne, orientation au
/// début, et plus grand écart à la moyenne.
pub fn attachments(model: &Model, clip: &Clip) -> Vec<(String, Vec3, Quat, f32)> {
    let Some((bone, offset)) = attachment(model, WEAPON_POINT) else {
        return Vec::new();
    };
    let player = Player::new(model, clip);
    let places: Vec<Mat4> = (0..clip.frames)
        .map(|frame| player.world(frame as f32)[bone] * offset)
        .collect();
    let at = |matrix: &Mat4| matrix.w_axis.truncate();
    let mean = places.iter().map(at).sum::<Vec3>() / places.len() as f32;
    let travel = places
        .iter()
        .map(|m| at(m).distance(mean))
        .fold(0.0, f32::max);
    let turn = places[0].to_scale_rotation_translation().1;
    vec![(WEAPON_POINT.to_owned(), mean, turn, travel)]
}

/// Os du modèle par plus grand écart de rotation à leur première clé, en
/// degrés, par ordre décroissant.
pub fn busiest(model: &Model, clip: &Clip) -> Vec<(String, f32)> {
    let mut moving: Vec<(String, f32)> = clip
        .bones
        .iter()
        .filter(|tracks| model.bones.iter().any(|bone| bone.name == tracks.name))
        .filter_map(|tracks| {
            let first = tracks.rotations.first()?.1;
            let angles = tracks.rotations.iter().map(|(_, q)| q.angle_between(first));
            Some((tracks.name.clone(), angles.fold(0.0, f32::max).to_degrees()))
        })
        .collect();
    moving.sort_by(|a, b| b.1.total_cmp(&a.1));
    moving
}

/// Os repères d'un humanoïde.
#[derive(Clone, Copy, Debug)]
pub struct Landmarks {
    pub pelvis: usize,
    pub head: usize,
    pub hands: [usize; 2],
    pub feet: [usize; 2],
}

impl Landmarks {
    pub fn find(model: &Model) -> Option<Self> {
        let rest = rest(model);
        let joints: Vec<Joint> = world(model, &rest)
            .iter()
            .zip(&model.bones)
            .map(|(matrix, bone)| Joint {
                parent: bone.parent,
                position: matrix.w_axis.truncate(),
            })
            .collect();
        let (rig, segments) = Rig::find(&joints)?;
        let bone = |segment: usize| {
            (0..joints.len()).find(|index| {
                usize::from(segments[*index]) == segment
                    && joints[*index].position.distance(rig.pivots[segment]) < 1e-4
            })
        };
        Some(Self {
            pelvis: bone(PELVIS)?,
            head: bone(HEAD)?,
            hands: [bone(ARM + 2)?, bone(ARM + 5)?],
            feet: [bone(LEG + 2)?, bone(LEG + 5)?],
        })
    }
}

/// Mouvement d'une animation, en mètres et secondes (gauche : +X, avant : +Z).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Motion {
    /// Vitesse de déplacement que suggèrent les pieds posés, qui reculent.
    pub velocity: Vec3,
    /// Déplacement du bassin du début à la fin.
    pub travel: Vec3,
    /// Hauteur moyenne du bassin et de la tête.
    pub pelvis: f32,
    pub head: f32,
    /// Hauteur minimale atteinte par les pieds.
    pub ground: f32,
    /// Place moyenne des mains (gauche, droite) par rapport au bassin.
    pub hands: [Vec3; 2],
    /// Plus grand écart d'une main à sa place moyenne.
    pub gesture: f32,
}

impl Motion {
    pub fn of(model: &Model, clip: &Clip, marks: &Landmarks) -> Self {
        let player = Player::new(model, clip);
        let frames: Vec<Vec<Vec3>> = (0..clip.frames)
            .map(|frame| {
                let world = player.world(frame as f32);
                world.iter().map(|m| m.w_axis.truncate()).collect()
            })
            .collect();
        let count = frames.len() as f32;
        let mean =
            |value: &dyn Fn(&Vec<Vec3>) -> Vec3| frames.iter().map(value).sum::<Vec3>() / count;
        let hands = marks
            .hands
            .map(|hand| mean(&|at| at[hand] - at[marks.pelvis]));
        let gesture = frames.iter().flat_map(|at| {
            let moved =
                |side: usize| (at[marks.hands[side]] - at[marks.pelvis]).distance(hands[side]);
            [moved(0), moved(1)]
        });
        // Vitesse médiane des pieds posés : insensible au poser et au lever.
        let mut speeds: [Vec<f32>; 2] = Default::default();
        let mut ground = f32::MAX;
        for foot in marks.feet {
            let low = frames.iter().map(|at| at[foot].y).fold(f32::MAX, f32::min);
            ground = ground.min(low);
            for pair in frames.windows(2) {
                let [from, to] = [pair[0][foot], pair[1][foot]];
                if from.y.max(to.y) < low + PLANTED {
                    speeds[0].push((from.x - to.x) * clip.fps);
                    speeds[1].push((from.z - to.z) * clip.fps);
                }
            }
        }
        let [x, z] = speeds.map(|mut values| {
            values.sort_by(f32::total_cmp);
            values.get(values.len() / 2).copied().unwrap_or(0.0)
        });
        let ends = |index: usize| frames[index][marks.pelvis];
        Self {
            velocity: Vec3::new(x, 0.0, z),
            travel: ends(frames.len() - 1) - ends(0),
            pelvis: mean(&|at| at[marks.pelvis]).y,
            head: mean(&|at| at[marks.head]).y,
            ground,
            hands,
            gesture: gesture.fold(0.0, f32::max),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_between_keys_and_holds_the_ends() {
        let keys = [(2, 1.0f32), (4, 3.0)];
        let at = |frame| sample(&keys, frame, |a, b, t| a + (b - a) * t);
        assert_eq!(at(0.0), Some(1.0));
        assert_eq!(at(3.0), Some(2.0));
        assert_eq!(at(9.0), Some(3.0));
        assert_eq!(sample(&[], 1.0, |a: f32, _, _| a), None);
    }
}
