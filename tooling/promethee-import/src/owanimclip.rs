// SPDX-License-Identifier: MIT
//! Lecture des animations `.owanimclip` 2.0 de DataTool. Voir `FORMATS.md`.

use glam::{Quat, Vec3};

use crate::reader::{ReadError, ReadResult, Reader};

const MAX_BONES: usize = 4096;
/// Images au plus : 10 minutes à 60 images par seconde.
const MAX_FRAMES: usize = 36_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    /// Images par seconde.
    pub fps: f32,
    /// Nombre d'images, première et dernière comprises.
    pub frames: usize,
    pub bones: Vec<BoneTracks>,
}

/// Clés d'un os, par image croissante. Valeurs relatives au parent, comme la
/// pose de référence du `.owmdl` ; une piste vide garde celle-ci.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BoneTracks {
    pub name: String,
    pub positions: Vec<(u32, Vec3)>,
    pub rotations: Vec<(u32, Quat)>,
    pub scales: Vec<(u32, Vec3)>,
}

#[derive(Debug, thiserror::Error)]
pub enum ClipError {
    #[error("version {major}.{minor} non prise en charge (2.0 attendue)")]
    Version { major: u16, minor: u16 },
    #[error(transparent)]
    Read(#[from] ReadError),
}

pub fn read(data: &[u8]) -> Result<Clip, ClipError> {
    let mut r = Reader::new(data);
    let (major, minor) = (r.u16()?, r.u16()?);
    if (major, minor) != (2, 0) {
        return Err(ClipError::Version { major, minor });
    }
    let bone_count = r.count_i32("nombre d'os")?;
    let fps = r.f32()?;
    let frames = r.count_i32("nombre d'images")?;
    if bone_count > MAX_BONES || frames > MAX_FRAMES || frames == 0 {
        return Err(r
            .error::<()>(format!("{bone_count} os, {frames} images : hors limites"))
            .unwrap_err()
            .into());
    }
    if !(fps.is_finite() && fps > 0.0) {
        return Err(r
            .error::<()>(format!("{fps} images par seconde"))
            .unwrap_err()
            .into());
    }
    // Au moins un nom vide et un nombre de pistes par os.
    r.ensure(bone_count, 5, "os")?;
    let bones = (0..bone_count)
        .map(|_| read_bone(&mut r, frames))
        .collect::<ReadResult<Vec<_>>>()?;
    if r.remaining() != 0 {
        return Err(r
            .error::<()>(format!("{} octets en trop", r.remaining()))
            .unwrap_err()
            .into());
    }
    Ok(Clip { fps, frames, bones })
}

fn read_bone(r: &mut Reader<'_>, frames: usize) -> ReadResult<BoneTracks> {
    let mut bone = BoneTracks {
        name: r.string()?,
        ..BoneTracks::default()
    };
    for _ in 0..r.count_i32("nombre de pistes")? {
        let kind = r.u32()?;
        let count = r.count_i32("nombre de clés")?;
        let components = r.count_i32("nombre de composantes")?;
        let expected = if kind == 1 { 4 } else { 3 };
        if kind > 2 || components != expected {
            return r.error(format!(
                "{} : piste de type {kind} à {components} composantes",
                bone.name
            ));
        }
        match kind {
            0 => bone.positions = keys(r, count, components, frames, Reader::vec3)?,
            1 => bone.rotations = keys(r, count, components, frames, Reader::quat)?,
            _ => bone.scales = keys(r, count, components, frames, Reader::vec3)?,
        }
    }
    // Deux quaternions opposés tournent pareil : garder le plus proche du
    // précédent, pour interpoler par le plus court chemin.
    let mut last: Option<Quat> = None;
    for (frame, turn) in &mut bone.rotations {
        if !turn.is_finite() || turn.length_squared() < 0.25 {
            return r.error(format!("{} : rotation invalide, image {frame}", bone.name));
        }
        *turn = turn.normalize();
        if last.is_some_and(|last| last.dot(*turn) < 0.0) {
            *turn = -*turn;
        }
        last = Some(*turn);
    }
    Ok(bone)
}

fn keys<'a, T>(
    r: &mut Reader<'a>,
    count: usize,
    components: usize,
    frames: usize,
    value: impl Fn(&mut Reader<'a>) -> ReadResult<T>,
) -> ReadResult<Vec<(u32, T)>> {
    r.ensure(count, 4 + 4 * components, "clés")?;
    let mut keys = Vec::with_capacity(count);
    for _ in 0..count {
        let frame = r.i32()?;
        match u32::try_from(frame) {
            Ok(frame) if (frame as usize) < frames => keys.push((frame, value(r)?)),
            _ => return r.error(format!("clé à l'image {frame} sur {frames}")),
        }
    }
    // DataTool ne garantit pas l'ordre.
    keys.sort_by_key(|(frame, _)| *frame);
    Ok(keys)
}

impl Clip {
    /// Durée, en secondes.
    pub fn duration(&self) -> f32 {
        (self.frames - 1) as f32 / self.fps
    }

    /// Sa première image seule.
    pub fn still(mut self) -> Self {
        self.frames = 1;
        for bone in &mut self.bones {
            bone.positions.truncate(1);
            bone.rotations.truncate(1);
            bone.scales.truncate(1);
        }
        self
    }

    /// Plus grand écart de rotation entre la première et la dernière clé, en
    /// degrés : proche de 0 pour une animation en boucle.
    pub fn loop_gap(&self) -> f32 {
        let gaps = self.bones.iter().filter_map(|bone| {
            let (first, last) = (bone.rotations.first()?, bone.rotations.last()?);
            Some(first.1.angle_between(last.1).to_degrees())
        });
        gaps.fold(0.0, f32::max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn string(out: &mut Vec<u8>, text: &str) {
        out.push(text.len() as u8);
        out.extend_from_slice(text.as_bytes());
    }

    /// Deux os, clés en désordre, quaternions de signes opposés.
    fn sample() -> Vec<u8> {
        let mut out = Vec::new();
        out.extend([2u16, 0].iter().flat_map(|v| v.to_le_bytes()));
        out.extend(2i32.to_le_bytes());
        out.extend(30f32.to_le_bytes());
        out.extend(31i32.to_le_bytes());
        string(&mut out, "bone_0001");
        out.extend(2i32.to_le_bytes());
        out.extend([0i32, 1, 3, 0].iter().flat_map(|v| v.to_le_bytes()));
        out.extend([1f32, 2.0, 3.0].iter().flat_map(|v| v.to_le_bytes()));
        out.extend([1i32, 2, 4].iter().flat_map(|v| v.to_le_bytes()));
        for (frame, turn) in [(30i32, [0f32, 0.0, 0.0, -1.0]), (0, [0.0, 0.0, 0.0, 1.0])] {
            out.extend(frame.to_le_bytes());
            out.extend(turn.iter().flat_map(|v| v.to_le_bytes()));
        }
        string(&mut out, "bone_0002");
        out.extend(0i32.to_le_bytes());
        out
    }

    #[test]
    fn reads_tracks_in_order() {
        let clip = read(&sample()).unwrap();
        assert_eq!((clip.fps, clip.frames, clip.bones.len()), (30.0, 31, 2));
        assert_eq!(clip.duration(), 1.0);
        let bone = &clip.bones[0];
        assert_eq!(bone.positions, [(0, Vec3::new(1.0, 2.0, 3.0))]);
        assert_eq!(bone.rotations, [(0, Quat::IDENTITY), (30, Quat::IDENTITY)]);
        assert!(clip.loop_gap() < 1e-3);
        assert!(clip.bones[1].rotations.is_empty());
    }

    /// Fichier tronqué n'importe où, ou aux comptes absurdes : une erreur.
    #[test]
    fn refuses_broken_files() {
        let data = sample();
        for length in 0..data.len() {
            assert!(read(&data[..length]).is_err(), "{length}");
        }
        assert!(read(&[&data[..], &[0]].concat()).is_err());
        let mut huge = data.clone();
        huge[4..8].copy_from_slice(&i32::MAX.to_le_bytes());
        assert!(read(&huge).is_err());
        let mut late = data;
        late[12..16].copy_from_slice(&30i32.to_le_bytes());
        assert!(read(&late).is_err(), "clé après la dernière image");
    }
}
