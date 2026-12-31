// SPDX-License-Identifier: MIT
//! Squelette complet d'un héros, ou de son arme, et ses animations, si son
//! paquet en a.
//!
//! Les pistes glTF sont échantillonnées une fois, au chargement
//! ([`SAMPLE_RATE`]) : en jeu, une pose n'est plus qu'un mélange de tableaux.

use std::collections::BTreeMap;

use glam::{Mat4, Quat, Vec3};

use crate::rig::{ARM, PELVIS, TORSO};

/// Images par seconde des animations gardées en mémoire (celles du jeu).
pub const SAMPLE_RATE: f32 = 30.0;
/// Images au plus par animation : une minute.
const MAX_FRAMES: f32 = 1800.0;

/// Place d'un os par rapport à son parent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Local {
    pub place: Vec3,
    pub turn: Quat,
    pub scale: Vec3,
}

impl Local {
    pub fn matrix(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.turn, self.place)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bone {
    pub parent: Option<usize>,
    /// Repère dans lequel se place une racine (nœud au-dessus du squelette).
    pub base: Mat4,
    pub rest: Local,
    /// Segment du squelette simplifié ([`crate::rig`]).
    pub segment: u8,
}

/// Animation échantillonnée : pour chaque image, chaque os.
#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub frames: Vec<Vec<Local>>,
}

impl Clip {
    /// Durée, en secondes.
    pub fn duration(&self) -> f32 {
        (self.frames.len().max(2) - 1) as f32 / SAMPLE_RATE
    }

    /// Images autour de l'avancée `part` (0 à 1), et le poids de chacune.
    ///
    /// Une courbe (Catmull-Rom) les relie : avec des droites, les membres
    /// changeraient de vitesse d'un coup, trente fois par seconde.
    pub fn around(&self, part: f32) -> impl Iterator<Item = (&[Local], f32)> {
        let last = self.frames.len() - 1;
        let at = part.clamp(0.0, 1.0) * last as f32;
        let from = (at as usize).min(last.saturating_sub(1));
        let t = at - from as f32;
        // Une boucle finit comme elle commence : son avant et son après sont à
        // l'autre bout.
        let round = last > 1 && self.loops();
        let before = match from {
            0 if round => last - 1,
            _ => from.saturating_sub(1),
        };
        let after = match from + 2 {
            next if next <= last => next,
            _ if round => 1,
            _ => last,
        };
        let (t2, t3) = (t * t, t * t * t);
        let weights = [
            // Les deux voisines d'abord : les autres peuvent peser moins que
            // rien.
            (from, 0.5 * (3.0 * t3 - 5.0 * t2 + 2.0)),
            ((from + 1).min(last), 0.5 * (-3.0 * t3 + 4.0 * t2 + t)),
            (before, 0.5 * (-t3 + 2.0 * t2 - t)),
            (after, 0.5 * (t3 - t2)),
        ];
        let weights = weights.into_iter().filter(|(_, weight)| *weight != 0.0);
        weights.map(|(frame, weight)| (self.frames[frame].as_slice(), weight))
    }

    /// La dernière image est la première.
    fn loops(&self) -> bool {
        let (Some(first), Some(last)) = (self.frames.first(), self.frames.last()) else {
            return false;
        };
        first
            .iter()
            .zip(last)
            .all(|(a, b)| a.place.abs_diff_eq(b.place, 1e-3) && a.turn.dot(b.turn).abs() > 0.9999)
    }
}

/// Des os quelconques, leurs animations et leurs points d'attache.
#[derive(Clone, Debug, PartialEq)]
pub struct Armature {
    pub bones: Vec<Bone>,
    pub clips: BTreeMap<String, Clip>,
    /// Points d'attache : leur os, et leur place par rapport à lui.
    pub points: Points,
    /// Os par profondeur croissante : un parent avant ses enfants.
    order: Vec<usize>,
    /// Repère du modèle → repère de l'os, en pose de référence.
    unposed: Vec<Mat4>,
}

pub type Points = BTreeMap<String, (usize, Mat4)>;

/// Squelette d'un humanoïde.
#[derive(Clone, Debug, PartialEq)]
pub struct Skeleton {
    armature: Armature,
    /// Os du buste, puis du haut du buste (qui porte les bras), et ceux
    /// qu'ils entraînent.
    pub torso: (usize, Vec<bool>),
    pub chest: (usize, Vec<bool>),
    /// Coude et poignet de la main gauche, puis de la droite.
    pub hands: [[usize; 2]; 2],
}

/// Pistes d'un os lues d'une animation glTF : instants et valeurs.
#[derive(Clone, Debug, Default)]
pub struct Tracks {
    pub places: Vec<(f32, Vec3)>,
    pub turns: Vec<(f32, Quat)>,
    pub scales: Vec<(f32, Vec3)>,
}

impl std::ops::Deref for Skeleton {
    type Target = Armature;

    fn deref(&self) -> &Armature {
        &self.armature
    }
}

impl Skeleton {
    /// `None` si ce n'est pas le squelette d'un humanoïde.
    pub fn new(armature: Armature) -> Option<Self> {
        let (bones, order) = (&armature.bones, &armature.order);
        let count = bones.len();
        // Premier os d'un segment : son parent est d'un autre segment.
        let segment = |index: usize| usize::from(bones[index].segment);
        let first = |wanted: usize| {
            order.iter().copied().find(|&index| {
                segment(index) == wanted && bones[index].parent.is_none_or(|p| segment(p) != wanted)
            })
        };
        let path = |mut index: usize| {
            let mut path = vec![index];
            while let Some(parent) = bones[index].parent {
                path.push(parent);
                index = parent;
            }
            path
        };
        let carried = |by: usize| (0..count).map(|index| path(index).contains(&by)).collect();
        let torso = first(TORSO)?;
        let arms = [path(first(ARM)?), path(first(ARM + 3)?)];
        let chest = arms[0]
            .iter()
            .copied()
            .find(|index| arms[1].contains(index))?;
        let hands = [
            [first(ARM + 1)?, first(ARM + 2)?],
            [first(ARM + 4)?, first(ARM + 5)?],
        ];
        let pelvis = first(PELVIS + 9).and_then(|thigh| bones[thigh].parent)?;
        let (torso, chest) = ((torso, carried(torso)), (chest, carried(chest)));
        let mut skeleton = Self {
            armature,
            torso,
            chest,
            hands,
        };
        skeleton.lower_air(pelvis);
        Some(skeleton)
    }

    /// L'animation en l'air du jeu est décalée en hauteur (son origine n'est
    /// pas aux pieds) : le bassin est ramené près de sa hauteur à l'arrêt.
    fn lower_air(&mut self, pelvis: usize) {
        let height = |clip: &Clip| self.globals(&clip.frames[0])[pelvis].w_axis.y;
        let (Some(idle), Some(air)) = (self.clips.get("idle"), self.clips.get("air")) else {
            return;
        };
        let shift = height(idle) - height(air);
        let roots: Vec<usize> = (0..self.bones.len())
            .filter(|index| self.bones[*index].parent.is_none())
            .collect();
        // Les variantes par direction ont le même décalage.
        let clips = self.armature.clips.iter_mut();
        for (_, clip) in clips.filter(|(name, _)| name.starts_with("air")) {
            for frame in &mut clip.frames {
                for root in &roots {
                    frame[*root].place.y += shift;
                }
            }
        }
    }
}

impl Armature {
    /// `clips` : pour chaque animation, les pistes de chaque os (dans l'ordre
    /// de `bones`). `None` si un os est son propre ancêtre.
    pub fn new(
        bones: Vec<Bone>,
        clips: BTreeMap<String, Vec<Tracks>>,
        points: Points,
    ) -> Option<Self> {
        let count = bones.len();
        let mut order = Vec::with_capacity(count);
        let mut placed = vec![false; count];
        while order.len() < count {
            let before = order.len();
            for (index, bone) in bones.iter().enumerate() {
                if !placed[index] && bone.parent.is_none_or(|p| placed.get(p) == Some(&true)) {
                    placed[index] = true;
                    order.push(index);
                }
            }
            if order.len() == before {
                return None; // cycle
            }
        }
        let mut armature = Self {
            bones,
            clips: BTreeMap::new(),
            points,
            order,
            unposed: Vec::new(),
        };
        let rest: Vec<Local> = armature.bones.iter().map(|bone| bone.rest).collect();
        let globals = armature.globals(&rest);
        armature.unposed = globals.iter().map(Mat4::inverse).collect();
        for (name, tracks) in clips {
            if let Some(clip) = armature.sample(&tracks) {
                armature.clips.insert(name, clip);
            }
        }
        Some(armature)
    }

    fn sample(&self, tracks: &[Tracks]) -> Option<Clip> {
        let ends = tracks.iter().flat_map(|t| {
            let last = [
                t.places.last().map(|k| k.0),
                t.turns.last().map(|k| k.0),
                t.scales.last().map(|k| k.0),
            ];
            last.into_iter().flatten()
        });
        let end = ends.fold(0.0, f32::max);
        let frames = (end * SAMPLE_RATE).round();
        if !(0.0..=MAX_FRAMES).contains(&frames) {
            return None;
        }
        let frames = (0..=frames as u32).map(|frame| {
            let at = frame as f32 / SAMPLE_RATE;
            let bones = self.bones.iter().zip(tracks);
            bones
                .map(|(bone, t)| Local {
                    place: between(&t.places, at, Vec3::lerp).unwrap_or(bone.rest.place),
                    turn: between(&t.turns, at, Quat::slerp).unwrap_or(bone.rest.turn),
                    scale: between(&t.scales, at, Vec3::lerp).unwrap_or(bone.rest.scale),
                })
                .collect()
        });
        Some(Clip {
            frames: frames.collect(),
        })
    }

    /// Place de chaque os dans le repère du modèle.
    pub fn globals(&self, pose: &[Local]) -> Vec<Mat4> {
        let mut globals = vec![Mat4::IDENTITY; self.bones.len()];
        for &index in &self.order {
            let bone = &self.bones[index];
            let parent = bone.parent.map_or(bone.base, |parent| globals[parent]);
            globals[index] = parent * pose[index].matrix();
        }
        globals
    }

    /// Place d'un point d'attache, d'après celles des os ([`Self::globals`]).
    pub fn point(&self, globals: &[Mat4], name: &str) -> Option<Mat4> {
        let (bone, offset) = self.points.get(name)?;
        Some(globals[*bone] * *offset)
    }

    /// Déplacement de chaque os depuis la pose de référence : ce que le GPU
    /// applique aux sommets.
    pub fn moves(&self, globals: &[Mat4]) -> Vec<Mat4> {
        let pairs = globals.iter().zip(&self.unposed);
        pairs.map(|(global, unposed)| *global * *unposed).collect()
    }
}

/// Valeur à l'instant `at` ; la première ou la dernière au-delà des clés.
fn between<T: Copy>(keys: &[(f32, T)], at: f32, mix: impl Fn(T, T, f32) -> T) -> Option<T> {
    let after = keys.partition_point(|(time, _)| *time <= at);
    match (after.checked_sub(1).map(|i| keys[i]), keys.get(after)) {
        (Some((a, from)), Some(&(b, to))) => Some(mix(from, to, (at - a) / (b - a))),
        (Some((_, value)), None) => Some(value),
        (None, first) => first.map(|(_, value)| *value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bone(parent: Option<usize>, segment: usize, place: Vec3) -> Bone {
        Bone {
            parent,
            base: Mat4::IDENTITY,
            rest: Local {
                place,
                turn: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
            segment: segment as u8,
        }
    }

    /// Bassin, buste, deux bras, deux cuisses ; un enfant avant son parent.
    fn person(clips: BTreeMap<String, Vec<Tracks>>) -> Skeleton {
        let mut bones = vec![
            bone(Some(1), TORSO, Vec3::Y * 0.3),
            bone(None, PELVIS, Vec3::Y),
        ];
        for (side, x) in [(0, 0.2), (3, -0.2)] {
            for part in 0..3 {
                let parent = if part == 0 { 0 } else { bones.len() - 1 };
                bones.push(bone(Some(parent), ARM + side + part, Vec3::X * x));
            }
            bones.push(bone(Some(1), 9 + side, Vec3::X * x));
        }
        let armature = Armature::new(bones, clips, Points::new()).expect("sans cycle");
        Skeleton::new(armature).expect("humanoïde")
    }

    #[test]
    fn the_rest_pose_moves_nothing() {
        let skeleton = person(BTreeMap::new());
        let rest: Vec<Local> = skeleton.bones.iter().map(|b| b.rest).collect();
        let globals = skeleton.globals(&rest);
        assert_eq!(globals[0].w_axis.truncate(), Vec3::Y * 1.3);
        for matrix in skeleton.moves(&globals) {
            assert!(matrix.abs_diff_eq(Mat4::IDENTITY, 1e-6));
        }
        assert_eq!((skeleton.torso.0, skeleton.chest.0), (0, 0));
        assert!(!skeleton.torso.1[1] && skeleton.torso.1[2]);
    }

    #[test]
    fn clips_are_sampled_and_missing_tracks_rest() {
        let mut tracks = vec![Tracks::default(); 10];
        tracks[1].places = vec![(0.0, Vec3::ZERO), (0.1, Vec3::Y * 3.0)];
        let skeleton = person([("run_0".to_owned(), tracks)].into());
        let clip = &skeleton.clips["run_0"];
        assert_eq!(clip.frames.len(), 4);
        let place = |bone: usize, part: f32| {
            let around = clip.around(part);
            around
                .map(|(frame, weight)| frame[bone].place * weight)
                .sum::<Vec3>()
        };
        assert!((place(1, 0.5).y - 1.5).abs() < 1e-5);
        let rest = place(0, 0.5);
        assert!(
            rest.abs_diff_eq(Vec3::Y * 0.3, 1e-6),
            "sans piste : au repos"
        );
    }

    #[test]
    fn a_loop_turns_without_a_jolt() {
        let circle = |i: usize| {
            let (y, x) = (i as f32 / 8.0 * std::f32::consts::TAU).sin_cos();
            vec![Local {
                place: Vec3::new(x, y, 0.0),
                turn: Quat::IDENTITY,
                scale: Vec3::ONE,
            }]
        };
        let clip = Clip {
            frames: (0..=8).map(|i| circle(i % 8)).collect(),
        };
        let at = |step: usize| {
            let part = (step % 800) as f32 / 800.0;
            let around = clip.around(part);
            around
                .map(|(frame, weight)| frame[0].place * weight)
                .sum::<Vec3>()
        };
        for step in 0..1600 {
            let [a, b, c] = [step, step + 1, step + 2].map(at);
            let jolt = ((c - b) - (b - a)).length() / (b - a).length();
            assert!(jolt < 0.05, "{step} : {jolt}");
        }
    }

    #[test]
    fn the_air_pose_is_brought_back_to_standing_height() {
        let clip = |height: f32| {
            let mut tracks = vec![Tracks::default(); 10];
            tracks[1].places = vec![(0.0, Vec3::Y * height)];
            tracks
        };
        let clips = [
            ("idle".to_owned(), clip(1.0)),
            ("air".to_owned(), clip(0.4)),
        ];
        let skeleton = person(clips.into());
        assert!((skeleton.clips["air"].frames[0][1].place.y - 1.0).abs() < 1e-6);
    }
}
