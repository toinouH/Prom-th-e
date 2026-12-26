// SPDX-License-Identifier: MIT
//! Squelette simplifié d'un personnage : 15 segments rigides (bassin, buste,
//! tête, bras, jambes) retrouvés par la **géométrie** du squelette d'origine,
//! pas par le nom de ses os. Le même jeu de mouvements anime ainsi n'importe
//! quel humanoïde, sans fichier d'animation.
//!
//! Chaque os suit le segment le plus proche au-dessus de lui ; un sommet garde
//! ses trois segments les plus lourds ([`pack`]).

use glam::Vec3;

use crate::skeleton::Skeleton;

pub const PELVIS: usize = 0;
pub const TORSO: usize = 1;
pub const HEAD: usize = 2;
/// Bras : épaule, avant-bras, main. `+ 3` : l'autre côté.
pub const ARM: usize = 3;
/// Jambe : cuisse, mollet, pied. `+ 3` : l'autre côté.
pub const LEG: usize = 9;
/// Segments par personnage (arrondi : le dernier est inutilisé).
pub const SEGMENTS: usize = 16;

/// Un os du modèle, dans l'ordre du squelette.
#[derive(Clone, Copy, Debug)]
pub struct Joint {
    pub parent: Option<usize>,
    /// Place dans la pose de référence, repère du modèle.
    pub position: Vec3,
}

/// Articulations du personnage en pose de référence (Y vers le haut, avant
/// vers +Z, gauche vers +X).
#[derive(Clone, Debug, PartialEq)]
pub struct Rig {
    /// Point autour duquel tourne chaque segment. Une main sans os a son
    /// poignet au bout de l'avant-bras.
    pub pivots: [Vec3; SEGMENTS],
    /// Squelette complet, si le paquet a des animations.
    pub skeleton: Option<Skeleton>,
}

impl Rig {
    /// Reconnaît un humanoïde : le squelette simplifié et le segment de
    /// chaque os. `None` : autre chose, à ne pas animer.
    pub fn find(joints: &[Joint]) -> Option<(Self, Vec<u8>)> {
        // Un parent mal placé (cycle) rendrait les remontées infinies.
        let ancestors = |mut index: usize| {
            let mut path = vec![index];
            while let Some(parent) = joints[index].parent {
                if parent >= joints.len() || path.len() > joints.len() {
                    return None;
                }
                path.push(parent);
                index = parent;
            }
            Some(path)
        };
        let paths: Vec<Vec<usize>> = (0..joints.len()).map(ancestors).collect::<Option<_>>()?;
        let at = |index: usize| joints[index].position;
        let top = joints.iter().map(|j| j.position.y).fold(0.0, f32::max);
        if !(0.5..5.0).contains(&top) {
            return None;
        }
        // Un membre : les deux os consécutifs les plus longs d'un même côté.
        let limb = |side: f32, leg: bool| {
            let beside = |index: usize| at(index).x * side > 0.03 * top;
            let fits = |a: usize, c: usize| {
                if leg {
                    at(a).y > 0.35 * top && at(c).y < 0.2 * top
                } else {
                    at(a).y > 0.7 * top && at(c).y > 0.4 * top
                }
            };
            let length = |a: usize, b: usize| at(a).distance(at(b));
            let best = |found: Vec<([usize; 3], f32)>| {
                found.into_iter().max_by(|a, b| a.1.total_cmp(&b.1))
            };
            let whole = paths.iter().filter_map(|path| {
                let &[c, b, a] = path.first_chunk()?;
                (beside(a) && beside(b) && beside(c) && fits(a, c))
                    .then(|| ([a, b, c], length(a, b) + length(b, c)))
            });
            // Bras sans os de main : épaule et coude seulement.
            let short = || {
                let pairs = paths.iter().filter_map(|path| {
                    let &[b, a] = path.first_chunk()?;
                    (!leg && beside(a) && beside(b) && fits(a, b))
                        .then(|| ([a, b, b], length(a, b)))
                });
                best(pairs.collect())
            };
            best(whole.collect()).or_else(short).map(|(limb, _)| limb)
        };
        let arms = [limb(1.0, false)?, limb(-1.0, false)?];
        let legs = [limb(1.0, true)?, limb(-1.0, true)?];
        // Dernier os commun aux deux côtés.
        let shared = |[left, right]: [usize; 2]| {
            let other = &paths[right];
            paths[left]
                .iter()
                .copied()
                .find(|index| other.contains(index))
        };
        let hips = shared([legs[0][0], legs[1][0]])?;
        let chest = shared([arms[0][0], arms[1][0]])?;
        // Le buste tourne à la taille : premier os au-dessus du bassin, qui
        // ne porte pas les jambes.
        let hip_height = at(legs[0][0]).y;
        let spine = paths[chest]
            .iter()
            .copied()
            .take_while(|index| !paths[legs[0][0]].contains(index))
            .filter(|index| at(*index).y > hip_height + 0.02 * top)
            .last()
            .unwrap_or(chest);
        let highest = (0..joints.len())
            .filter(|index| at(*index).x.abs() < 0.03 * top && paths[*index].contains(&chest))
            .max_by(|a, b| at(*a).y.total_cmp(&at(*b).y))?;
        let shoulders = at(arms[0][0]).y;
        let head = paths[highest]
            .iter()
            .copied()
            .take_while(|index| *index != chest)
            .filter(|index| at(*index).y > shoulders + 0.02 * top)
            .last()?;

        let mut pivots = [Vec3::ZERO; SEGMENTS];
        let mut roots = vec![(hips, PELVIS), (spine, TORSO), (head, HEAD)];
        (pivots[PELVIS], pivots[TORSO], pivots[HEAD]) = (at(hips), at(spine), at(head));
        for (side, (arm, leg)) in arms.iter().zip(&legs).enumerate() {
            for (base, limb) in [(ARM, arm), (LEG, leg)] {
                for (part, joint) in limb.iter().enumerate() {
                    let segment = base + side * 3 + part;
                    pivots[segment] = at(*joint);
                    if part < 2 || limb[2] != limb[1] {
                        roots.push((*joint, segment));
                    } else {
                        pivots[segment] = at(limb[1]) * 2.0 - at(limb[0]);
                    }
                }
            }
        }
        let segments = paths
            .iter()
            .map(|path| {
                path.iter()
                    .find_map(|index| roots.iter().find(|(root, _)| root == index))
                    .map_or(PELVIS as u8, |(_, segment)| *segment as u8)
            })
            .collect();
        let rig = Self {
            pivots,
            skeleton: None,
        };
        Some((rig, segments))
    }

    /// Longueur d'une jambe, de la hanche à la cheville.
    pub fn leg_length(&self) -> f32 {
        let [hip, knee, ankle] = [0, 1, 2].map(|part| self.pivots[LEG + part]);
        hip.distance(knee) + knee.distance(ankle)
    }
}

/// Matrices au plus par personnage : un sommet les désigne sur 10 bits.
pub const MAX_MATRICES: usize = 1024;

/// Matrices d'un sommet et leurs poids, dans deux flottants (entiers exacts
/// sur 24 bits) : `m0 + 1024 m1 + 2^20 (m2 % 16)`, et
/// `p0 + 256 p1 + 65536 (m2 / 16)`, poids en 255es ; le troisième poids est le
/// reste. Une matrice est un segment, ou un os du squelette complet
/// ([`crate::skeleton`]). Lu par `modules/pose.slang`.
pub fn pack(influences: impl IntoIterator<Item = (u16, f32)>) -> [f32; 2] {
    let mut sums: Vec<(u16, f32)> = Vec::with_capacity(4);
    for (matrix, weight) in influences {
        if weight > 0.0 {
            match sums.iter_mut().find(|(known, _)| *known == matrix) {
                Some((_, sum)) => *sum += weight,
                None => sums.push((matrix, weight)),
            }
        }
    }
    sums.sort_by(|a, b| b.1.total_cmp(&a.1));
    sums.resize(3, (0, 0.0));
    let total: f32 = sums.iter().map(|(_, weight)| weight).sum();
    if total <= 0.0 {
        return [0.0, 255.0];
    }
    let [a, b, c] = [0, 1, 2].map(|k| u32::from(sums[k].0) % MAX_MATRICES as u32);
    let first = (sums[0].1 / total * 255.0).round() as u32;
    let second = ((sums[1].1 / total * 255.0).round() as u32).min(255 - first);
    [
        (a + (b << 10) + ((c % 16) << 20)) as f32,
        (first + (second << 8) + ((c / 16) << 16)) as f32,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Os : (parent, x, y, z).
    fn joints(spec: &[(i32, f32, f32, f32)]) -> Vec<Joint> {
        spec.iter()
            .map(|&(parent, x, y, z)| Joint {
                parent: usize::try_from(parent).ok(),
                position: Vec3::new(x, y, z),
            })
            .collect()
    }

    /// Bras écartés, clavicules, doigts, os de torsion : comme un héros.
    #[test]
    fn a_detailed_skeleton_is_recognised() {
        let mut spec = vec![
            (-1, 0.0, 0.0, 0.0),
            (0, 0.0, 1.1, 0.0),
            (1, 0.0, 1.26, 0.0),
            (2, 0.0, 1.4, 0.0),
            (3, 0.0, 1.6, 0.0),
            (4, 0.0, 1.67, 0.0),
            (1, 0.0, 1.1, 0.0),
        ];
        for side in [1.0, -1.0] {
            let n = spec.len() as i32;
            spec.extend([
                (3, 0.03 * side, 1.46, 0.0),     // clavicule
                (n, 0.18 * side, 1.46, 0.0),     // épaule
                (n + 1, 0.36 * side, 1.29, 0.0), // coude
                (n + 2, 0.53 * side, 1.12, 0.0), // poignet
                (n + 3, 0.6 * side, 1.04, 0.0),  // doigt
                (n + 1, 0.27 * side, 1.37, 0.0), // torsion
                (6, 0.09 * side, 1.04, 0.0),     // hanche
                (n + 6, 0.15 * side, 0.6, 0.0),  // genou
                (n + 7, 0.22 * side, 0.14, 0.0), // cheville
                (n + 8, 0.25 * side, 0.05, 0.1), // orteils
            ]);
        }
        let (rig, segments) = Rig::find(&joints(&spec)).expect("humanoïde");
        assert_eq!(rig.pivots[ARM], Vec3::new(0.18, 1.46, 0.0));
        assert_eq!(rig.pivots[ARM + 5], Vec3::new(-0.53, 1.12, 0.0));
        assert_eq!(rig.pivots[LEG + 1], Vec3::new(0.15, 0.6, 0.0));
        assert_eq!(rig.pivots[TORSO].y, 1.26);
        assert_eq!(rig.pivots[HEAD].y, 1.6);
        let expected = [0, 0, 1, 1, 2, 2, 0, 1, 3, 4, 5, 5, 3, 9, 10, 11, 11];
        assert_eq!(segments[..17], expected);
        assert!((rig.leg_length() - 0.909).abs() < 0.01);
    }

    #[test]
    fn a_chair_is_not_a_person() {
        let chair = joints(&[(-1, 0.0, 0.0, 0.0), (0, 0.3, 0.5, 0.0), (1, 0.3, 0.9, 0.0)]);
        assert!(Rig::find(&chair).is_none());
        assert!(Rig::find(&[]).is_none());
        // Cycle : refusé, sans boucler.
        assert!(Rig::find(&joints(&[(1, 0.0, 1.0, 0.0), (0, 0.0, 2.0, 0.0)])).is_none());
    }

    #[test]
    fn weights_are_packed_exactly() {
        // Comme le shader.
        let unpack = |[x, y]: [f32; 2]| {
            let (x, y) = (x as u32, y as u32);
            let matrices = [x % 1024, x / 1024 % 1024, x / 1_048_576 + y / 65536 * 16];
            (matrices, [y % 256, y / 256 % 256])
        };
        assert_eq!(unpack(pack([(4, 1.0)])), ([4, 0, 0], [255, 0]));
        let packed = pack([(1, 0.25), (9, 0.5), (1, 0.05), (0, 0.2)]);
        assert_eq!(unpack(packed), ([9, 1, 0], [128, 77]));
        // Derniers os possibles, poids presque égaux : toujours exact.
        let packed = pack([(1023, 0.34), (1022, 0.33), (1021, 0.33)]);
        assert_eq!(unpack(packed), ([1023, 1022, 1021], [87, 84]));
        assert_eq!(pack([]), [0.0, 255.0]);
    }
}
