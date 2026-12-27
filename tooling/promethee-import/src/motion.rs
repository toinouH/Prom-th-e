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

/// Écart de longueur d'une cuisse ou d'un tibia à partir duquel une animation
/// a été faite pour un autre squelette.
const OTHER_BODY: f32 = 0.05;
/// Écart de hauteur des chevilles qu'on corrige, en mètres. Au-delà,
/// l'animation ne pose sans doute pas les pieds.
const MAX_LIFT: f32 = 0.1;

/// Adapte à ce modèle une animation faite pour un autre corps (le jeu en a de
/// communes à tous les héros, comme la marche accroupie). Les os reprennent
/// leurs longueurs ; les pieds gardent leur trajectoire et leur orientation, à
/// la hauteur de cheville du modèle, et les genoux se plient en conséquence.
/// Renvoie faux, sans rien changer, si l'animation est à la bonne taille.
pub fn fit(model: &Model, clip: &mut Clip, marks: &Landmarks) -> bool {
    let parent = |bone: usize| model.bones[bone].parent;
    let at = |world: &[Mat4], bone: usize| world[bone].w_axis.truncate();
    let turn = |matrix: &Mat4| matrix.to_scale_rotation_translation().1;
    let own = world(model, &rest(model));
    let mut legs = Vec::new();
    for foot in marks.feet {
        let Some((knee, hip)) = parent(foot).and_then(|knee| Some((knee, parent(knee)?))) else {
            return false;
        };
        legs.push([hip, knee, foot]);
    }
    let player = Player::new(model, clip);
    let theirs: Vec<Vec<Mat4>> = (0..clip.frames)
        .map(|frame| player.world(frame as f32))
        .collect();
    let length = |world: &[Mat4], [a, b]: [usize; 2]| at(world, a).distance(at(world, b));
    // Longueur médiane : elle varie sur quelques images.
    let other = legs.iter().any(|&[hip, knee, foot]| {
        [[hip, knee], [knee, foot]].into_iter().any(|bone| {
            let mut lengths: Vec<f32> = theirs.iter().map(|world| length(world, bone)).collect();
            lengths.sort_by(f32::total_cmp);
            let usual = lengths.get(lengths.len() / 2).copied().unwrap_or(0.0);
            (usual / length(&own, bone) - 1.0).abs() > OTHER_BODY
        })
    });
    if !other {
        return false;
    }
    let lowest = |world: &[Mat4]| at(world, marks.feet[0]).y.min(at(world, marks.feet[1]).y);
    let ground = theirs.iter().map(|w| lowest(w)).fold(f32::MAX, f32::min);
    let lift = Vec3::Y
        * Some(lowest(&own) - ground)
            .filter(|l| l.abs() < MAX_LIFT)
            .unwrap_or(0.0);

    // Longueurs du modèle sous le bassin ; le bassin suit les chevilles.
    let below = |bone: usize| {
        std::iter::successors(parent(bone), |b| parent(*b)).any(|above| above == marks.pelvis)
    };
    for tracks in &mut clip.bones {
        let bone = model.bones.iter().position(|bone| bone.name == tracks.name);
        if bone.is_some_and(below) {
            tracks.positions.clear();
        }
    }
    let frames = || (0u32..).zip(&theirs);
    let raised = frames().map(|(frame, world)| {
        let above = parent(marks.pelvis).map_or(Mat4::IDENTITY, |bone| world[bone]);
        let place = above
            .inverse()
            .transform_point3(at(world, marks.pelvis) + lift);
        (frame, place)
    });
    let raised = raised.collect();
    track(clip, model, marks.pelvis).positions = raised;

    let player = Player::new(model, clip);
    let ours: Vec<Vec<Mat4>> = (0..clip.frames)
        .map(|frame| player.world(frame as f32))
        .collect();
    for [hip, knee, foot] in legs {
        let (thigh, shin) = (length(&own, [hip, knee]), length(&own, [knee, foot]));
        let ankle = model.bones[foot].translation;
        let mut turns: [Vec<(u32, Quat)>; 3] = Default::default();
        for ((frame, theirs), ours) in frames().zip(&ours) {
            let from = at(ours, hip);
            let bent = at(theirs, knee) + lift;
            let to = at(theirs, foot) + lift;
            let joint = bend(from, bent, to, thigh, shin);
            let aim = |turn: Quat, now: Vec3, wanted: Vec3| {
                Quat::from_rotation_arc(now.normalize(), wanted.normalize()) * turn
            };
            let upper = aim(turn(&ours[hip]), at(ours, knee) - from, joint - from);
            let lower = turn(&theirs[knee]);
            let lower = aim(lower, lower * ankle, to - joint);
            let above = parent(hip).map_or(Quat::IDENTITY, |bone| turn(&ours[bone]));
            turns[0].push((frame, above.inverse() * upper));
            turns[1].push((frame, upper.inverse() * lower));
            turns[2].push((frame, lower.inverse() * turn(&theirs[foot])));
        }
        for (bone, turns) in [hip, knee, foot].into_iter().zip(turns) {
            track(clip, model, bone).rotations = turns;
        }
    }
    true
}

/// Mouvement `layer` superposé à la première image de `idle`. Ses valeurs sont
/// relatives à la pose de l'os : le résultat est une animation ordinaire, dont
/// l'écart à `idle` peut être ajouté à n'importe quelle autre.
pub fn over(model: &Model, idle: &Clip, layer: &Clip) -> Clip {
    let base = Player::new(model, idle).local(0.0);
    let tracks: HashMap<&str, &BoneTracks> =
        layer.bones.iter().map(|b| (b.name.as_str(), b)).collect();
    let bones = model.bones.iter().zip(base);
    let bones = bones.map(|(bone, (place, turn, scale))| {
        let mut own = tracks
            .get(bone.name.as_str())
            .map_or_else(BoneTracks::default, |tracks| (*tracks).clone());
        own.name.clone_from(&bone.name);
        own.positions.iter_mut().for_each(|(_, p)| *p += place);
        own.rotations.iter_mut().for_each(|(_, q)| *q = turn * *q);
        own.scales.iter_mut().for_each(|(_, s)| *s *= scale);
        if own.positions.is_empty() {
            own.positions.push((0, place));
        }
        if own.rotations.is_empty() {
            own.rotations.push((0, turn));
        }
        if own.scales.is_empty() {
            own.scales.push((0, scale));
        }
        own
    });
    Clip {
        fps: layer.fps,
        frames: layer.frames,
        bones: bones.collect(),
    }
}

/// Pose en l'air : le jeu place le corps à la hauteur qu'il a dans le saut, et
/// pas toujours depuis le même point. Ici c'est la simulation qui l'élève : le
/// bassin revient à la hauteur `standing` qu'il a debout, ou plus haut si les
/// jambes se tendent, pour que les pieds ne passent pas sous le corps. Le
/// buste, que le jeu allonge jusqu'à 30 % en chute, garde ses longueurs de
/// l'arrêt (`idle`).
pub fn settle(model: &Model, clip: &mut Clip, marks: &Landmarks, idle: &Clip) {
    let standing = Motion::of(model, idle, marks).pelvis;
    let ankle = world(model, &rest(model))[marks.feet[0]].w_axis.y;
    let player = Player::new(model, clip);
    let places = (0..clip.frames as u32).map(|frame| {
        let world = player.world(frame as f32);
        let at = |bone: usize| world[bone].w_axis.truncate();
        let pelvis = at(marks.pelvis);
        let lowest = at(marks.feet[0]).y.min(at(marks.feet[1]).y);
        let height = standing.max(ankle + pelvis.y - lowest);
        let above = model.bones[marks.pelvis].parent;
        let above = above.map_or(Mat4::IDENTITY, |bone| world[bone]);
        let place = above.inverse().transform_point3(pelvis.with_y(height));
        (frame, place)
    });
    let places = places.collect();
    track(clip, model, marks.pelvis).positions = places;
    let own = Player::new(model, idle).local(0.0);
    let trunk = std::iter::successors(Some(marks.head), |bone| model.bones[*bone].parent);
    let trunk: Vec<usize> = trunk.collect();
    if let Some(end) = trunk.iter().position(|bone| *bone == marks.pelvis) {
        for bone in &trunk[..end] {
            track(clip, model, *bone).positions = vec![(0, own[*bone].0)];
        }
    }
}

/// Écart de place de la main gauche, vue de la droite, au-delà duquel une
/// animation ne tient pas l'arme de ce héros, en mètres.
const GRIP: f32 = 0.1;

/// Le jeu prête des animations d'un héros à l'autre : les marches accroupies de
/// Soldat 76 ont les bras de Tracer. Quand `clip` ne tient pas l'arme comme
/// `run`, la course dans la même direction, il en reprend le buste et les bras.
/// Renvoie faux, sans rien changer, s'il la tient.
pub fn hold(model: &Model, clip: &mut Clip, marks: &Landmarks, run: &Clip) -> bool {
    let grip = |clip: &Clip| {
        let world = Player::new(model, clip).world(0.0);
        let right = world[marks.hands[1]];
        right
            .inverse()
            .transform_point3(world[marks.hands[0]].w_axis.truncate())
    };
    let parents =
        |bone| std::iter::successors(Some(bone), |bone: &usize| model.bones[*bone].parent);
    let torso = parents(marks.head)
        .take_while(|bone| *bone != marks.pelvis)
        .last();
    let Some(torso) = torso.filter(|bone| model.bones[*bone].parent == Some(marks.pelvis)) else {
        return false;
    };
    if grip(clip).distance(grip(run)) < GRIP {
        return false;
    }
    let turn = |matrix: &Mat4| matrix.to_scale_rotation_translation().1;
    let carried: Vec<usize> = (0..model.bones.len())
        .filter(|bone| parents(*bone).any(|bone| bone == torso))
        .collect();
    let mut tracks: Vec<BoneTracks> = carried.iter().map(|_| BoneTracks::default()).collect();
    {
        let (legs, arms) = (Player::new(model, clip), Player::new(model, run));
        let pace = (run.frames - 1) as f32 / (clip.frames - 1).max(1) as f32;
        for frame in 0..clip.frames as u32 {
            let at = frame as f32 * pace;
            let local = arms.local(at);
            // Le buste garde l'orientation de la course, quoi que fasse le bassin.
            let wanted = turn(&legs.world(frame as f32)[marks.pelvis]).inverse()
                * turn(&arms.world(at)[torso]);
            for (bone, tracks) in carried.iter().zip(&mut tracks) {
                let (place, turn, scale) = local[*bone];
                let turn = if *bone == torso { wanted } else { turn };
                tracks.positions.push((frame, place));
                tracks.rotations.push((frame, turn));
                tracks.scales.push((frame, scale));
            }
        }
    }
    for (bone, tracks) in carried.into_iter().zip(tracks) {
        let name = model.bones[bone].name.clone();
        *track(clip, model, bone) = BoneTracks { name, ..tracks };
    }
    true
}

/// Pistes d'un os, ajoutées si l'animation ne le bouge pas.
fn track<'a>(clip: &'a mut Clip, model: &Model, bone: usize) -> &'a mut BoneTracks {
    let name = &model.bones[bone].name;
    let index = clip.bones.iter().position(|tracks| tracks.name == *name);
    let index = index.unwrap_or_else(|| {
        clip.bones.push(BoneTracks {
            name: name.clone(),
            ..BoneTracks::default()
        });
        clip.bones.len() - 1
    });
    &mut clip.bones[index]
}

/// Place du genou entre la hanche et la cheville, plié du côté de `side`.
fn bend(hip: Vec3, side: Vec3, foot: Vec3, thigh: f32, shin: f32) -> Vec3 {
    let line = foot - hip;
    let reach = line
        .length()
        .clamp((thigh - shin).abs() + 1e-3, thigh + shin - 1e-3);
    let along = line.normalize_or(Vec3::NEG_Y);
    // Jambe tendue : le genou se plie vers l'avant.
    let ahead = Some((side - hip).reject_from_normalized(along))
        .filter(|ahead| ahead.length() > 1e-3)
        .map_or(Vec3::Z, Vec3::normalize);
    let near = (thigh * thigh - shin * shin + reach * reach) / (2.0 * reach);
    hip + along * near + ahead * (thigh * thigh - near * near).max(0.0).sqrt()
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
    use crate::owmdl::Bone;

    #[test]
    fn samples_between_keys_and_holds_the_ends() {
        let keys = [(2, 1.0f32), (4, 3.0)];
        let at = |frame| sample(&keys, frame, |a, b, t| a + (b - a) * t);
        assert_eq!(at(0.0), Some(1.0));
        assert_eq!(at(3.0), Some(2.0));
        assert_eq!(at(9.0), Some(3.0));
        assert_eq!(sample(&[], 1.0, |a: f32, _, _| a), None);
    }

    #[test]
    fn layers_are_added_to_the_idle_pose() {
        let track = |place, turn| BoneTracks {
            name: "os".into(),
            positions: vec![(0, place)],
            rotations: vec![(0, turn)],
            scales: Vec::new(),
        };
        let clip = |tracks| Clip {
            fps: 30.0,
            frames: 1,
            bones: tracks,
        };
        let model = Model {
            bones: vec![Bone {
                name: "os".into(),
                parent: None,
                translation: Vec3::ZERO,
                scale: Vec3::splat(2.0),
                rotation: Quat::IDENTITY,
            }],
            ..Model::default()
        };
        let quarter = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let bend = Quat::from_rotation_x(0.2);
        let idle = clip(vec![track(Vec3::Y, quarter)]);
        let added = over(&model, &idle, &clip(vec![track(Vec3::Z, bend)]));
        assert_eq!(added.bones[0].positions, [(0, Vec3::Y + Vec3::Z)]);
        assert!(
            added.bones[0].rotations[0]
                .1
                .abs_diff_eq(quarter * bend, 1e-6)
        );
        assert_eq!(added.bones[0].scales, [(0, Vec3::splat(2.0))]);
        // Sans piste : la pose d'arrêt.
        let still = over(&model, &idle, &clip(Vec::new()));
        assert_eq!(still.bones[0].positions, [(0, Vec3::Y)]);
        assert_eq!(still.bones[0].rotations, [(0, quarter)]);
    }

    /// Une animation d'un corps aux cuisses plus courtes et aux chevilles plus
    /// basses : les pieds suivent leur trajectoire, avec les os du modèle.
    #[test]
    fn clips_of_another_body_are_fitted() {
        let bone = |name: &str, parent, [x, y]: [f32; 2]| Bone {
            name: name.into(),
            parent,
            translation: Vec3::new(x, y, 0.0),
            scale: Vec3::ONE,
            rotation: Quat::IDENTITY,
        };
        let body = |thigh: f32, shin: f32, ankle: f32| {
            vec![
                bone("racine", None, [0.0, 0.0]),
                bone("bassin", Some(0), [0.0, thigh + shin + ankle]),
                bone("cuisse_g", Some(1), [0.1, 0.0]),
                bone("genou_g", Some(2), [0.0, -thigh]),
                bone("pied_g", Some(3), [0.0, -shin]),
                bone("cuisse_d", Some(1), [-0.1, 0.0]),
                bone("genou_d", Some(5), [0.0, -thigh]),
                bone("pied_d", Some(6), [0.0, -shin]),
            ]
        };
        let model = Model {
            bones: body(0.45, 0.45, 0.13),
            ..Model::default()
        };
        let marks = Landmarks {
            pelvis: 1,
            head: 1,
            hands: [1, 1],
            feet: [4, 7],
        };
        // Un pied posé, l'autre jambe se plie de plus en plus.
        let clip = |bones: Vec<Bone>| Clip {
            fps: 30.0,
            frames: 3,
            bones: (0..)
                .zip(bones)
                .map(|(index, bone)| {
                    let bent = match index {
                        5 => -0.5,
                        6 => 0.9,
                        _ => 0.0,
                    };
                    let turn = |frame: u32| Quat::from_rotation_x(bent * frame as f32);
                    BoneTracks {
                        name: bone.name,
                        positions: vec![(0, bone.translation)],
                        rotations: (0..3).map(|frame| (frame, turn(frame))).collect(),
                        scales: Vec::new(),
                    }
                })
                .collect(),
        };
        let before = clip(body(0.40, 0.49, 0.08));
        let mut after = before.clone();
        assert!(fit(&model, &mut after, &marks));
        let (theirs, ours) = (Player::new(&model, &before), Player::new(&model, &after));
        // Le pied le plus bas arrive à la hauteur des chevilles du modèle.
        let feet = [0.0, 1.0, 2.0].map(|frame| {
            let world = theirs.world(frame);
            world[4].w_axis.y.min(world[7].w_axis.y)
        });
        let lift = 0.13 - feet.into_iter().fold(f32::MAX, f32::min);
        assert!(lift > 0.03);
        for frame in [0.0, 1.0, 2.0] {
            let (theirs, ours) = (theirs.world(frame), ours.world(frame));
            let at = |world: &[Mat4], bone: usize| world[bone].w_axis.truncate();
            for [hip, knee, foot] in [[2, 3, 4], [5, 6, 7]] {
                let moved = at(&ours, foot) - at(&theirs, foot);
                assert!(moved.distance(Vec3::Y * lift) < 3e-3, "{moved}");
                assert!((at(&ours, hip).distance(at(&ours, knee)) - 0.45).abs() < 1e-4);
                let [a, b] = [&theirs, &ours].map(|w| w[foot].transform_vector3(Vec3::Z));
                assert!(a.distance(b) < 1e-3, "{a} {b}");
            }
        }
        // Une animation à sa taille n'est pas touchée.
        let mut same = clip(body(0.45, 0.45, 0.13));
        let before = same.clone();
        assert!(!fit(&model, &mut same, &marks));
        assert_eq!(same, before);
    }
}
