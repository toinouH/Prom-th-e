// SPDX-License-Identifier: MIT
//! Lecture des modèles `.owmdl` 2.0 de DataTool. Voir `FORMATS.md`.
//!
//! Les données sont ramenées dans le repère d'origine du jeu, qui est aussi
//! celui du glTF : sommets `(x, z, -y)` du fichier, UV `(u, 1 - v)`.

use glam::{EulerRot, Quat, Vec2, Vec3, Vec4};

use crate::reader::{ReadError, ReadResult, Reader};

/// Bornes de sécurité : bien au-delà des modèles du jeu, bien en deçà d'un
/// fichier malveillant qui voudrait épuiser la mémoire.
const MAX_BONES: usize = 4096;
const MAX_MESHES: usize = 4096;
const MAX_HARDPOINTS: usize = 4096;
const MAX_VERTICES: usize = 4_000_000;
const MAX_TRIANGLES: usize = 8_000_000;
const MAX_UV_SETS: u8 = 8;
const MAX_INFLUENCES: u8 = 16;

/// Indice d'os signifiant « aucun ».
pub const NO_BONE: u16 = 0xFFFF;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Model {
    pub model_look: String,
    pub name: String,
    pub guid: u32,
    pub bones: Vec<Bone>,
    pub meshes: Vec<Mesh>,
    pub hardpoints: Vec<Hardpoint>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bone {
    pub name: String,
    /// `None` pour une racine.
    pub parent: Option<usize>,
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mesh {
    pub name: String,
    pub material: u64,
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    pub tangents: Vec<Vec4>,
    /// Un vecteur par jeu d'UV.
    pub uvs: Vec<Vec<Vec2>>,
    /// Influences par sommet : `(os, poids)`, sans les entrées vides.
    pub influences: Vec<Vec<(u16, f32)>>,
    pub colors: [Vec<Vec4>; 2],
    pub triangles: Vec<[u32; 3]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hardpoint {
    pub name: String,
    pub bone: String,
    pub position: Vec3,
    pub rotation: Quat,
}

#[derive(Debug, thiserror::Error)]
pub enum OwmdlError {
    #[error("version {major}.{minor} non prise en charge (2.0 attendue)")]
    Version { major: u16, minor: u16 },
    #[error(transparent)]
    Read(#[from] ReadError),
}

/// Sommet DataTool `(x, -z, y)` -> repère du jeu et du glTF.
fn from_file_axes(v: Vec3) -> Vec3 {
    Vec3::new(v.x, v.z, -v.y)
}

/// Angles d'Euler à axes fixes X puis Y puis Z : `R = Rz · Ry · Rx`.
pub fn euler_xyz_static(angles: Vec3) -> Quat {
    Quat::from_euler(EulerRot::ZYX, angles.z, angles.y, angles.x)
}

pub fn read(data: &[u8]) -> Result<Model, OwmdlError> {
    let mut r = Reader::new(data);
    let major = r.u16()?;
    let minor = r.u16()?;
    if (major, minor) != (2, 0) {
        return Err(OwmdlError::Version { major, minor });
    }
    let model_look = r.string()?;
    let name = r.string()?;
    let guid = r.u32()?;
    let bone_count = usize::from(r.u16()?);
    let mesh_count = r.u32()? as usize;
    let hardpoint_count = r.count_i32("nombre de points d'attache")?;
    limit(&r, bone_count, MAX_BONES, "os")?;
    limit(&r, mesh_count, MAX_MESHES, "maillages")?;
    limit(&r, hardpoint_count, MAX_HARDPOINTS, "points d'attache")?;

    let mut bones = Vec::with_capacity(bone_count);
    for index in 0..bone_count {
        bones.push(read_bone(&mut r, index, bone_count)?);
    }
    let mut meshes = Vec::with_capacity(mesh_count);
    for _ in 0..mesh_count {
        meshes.push(read_mesh(&mut r, bone_count)?);
    }
    let mut hardpoints = Vec::with_capacity(hardpoint_count);
    for _ in 0..hardpoint_count {
        hardpoints.push(Hardpoint {
            name: r.string()?,
            bone: r.string()?,
            position: r.vec3()?,
            rotation: r.quat()?,
        });
    }
    if r.remaining() != 0 {
        return Err(r
            .error::<()>(format!("{} octets en trop après le modèle", r.remaining()))
            .unwrap_err()
            .into());
    }
    Ok(Model {
        model_look,
        name,
        guid,
        bones,
        meshes,
        hardpoints,
    })
}

fn limit(r: &Reader<'_>, count: usize, max: usize, what: &str) -> ReadResult<()> {
    if count > max {
        r.error(format!("{count} {what}, maximum {max}"))
    } else {
        Ok(())
    }
}

fn read_bone(r: &mut Reader<'_>, index: usize, count: usize) -> ReadResult<Bone> {
    let name = r.string()?;
    let parent = match r.i16()? {
        -1 => None,
        p if p >= 0 && (p as usize) < count && (p as usize) != index => Some(p as usize),
        p => return r.error(format!("os {index} : parent {p} invalide")),
    };
    let translation = r.vec3()?;
    let scale = r.vec3()?;
    let rotation = euler_xyz_static(r.vec3()?);
    Ok(Bone {
        name,
        parent,
        translation,
        rotation,
        scale,
    })
}

fn read_mesh(r: &mut Reader<'_>, bone_count: usize) -> ReadResult<Mesh> {
    let name = r.string()?;
    let material = r.u64()?;
    let uv_sets = r.u8()?;
    let vertices = r.count_i32("nombre de sommets")?;
    let triangle_count = r.count_i32("nombre de triangles")?;
    let influences = r.u8()?;
    if uv_sets > MAX_UV_SETS {
        return r.error(format!(
            "{name} : {uv_sets} jeux d'UV, maximum {MAX_UV_SETS}"
        ));
    }
    if influences > MAX_INFLUENCES {
        return r.error(format!(
            "{name} : {influences} influences, maximum {MAX_INFLUENCES}"
        ));
    }
    limit(r, vertices, MAX_VERTICES, "sommets")?;
    limit(r, triangle_count, MAX_TRIANGLES, "triangles")?;
    if influences > 0 && bone_count == 0 {
        return r.error(format!("{name} : influences d'os sans squelette"));
    }

    // Taille de tout ce qui suit, vérifiée avant d'allouer.
    let per_vertex = 12 + 12 + 16 + 8 * usize::from(uv_sets) + 6 * usize::from(influences) + 32;
    r.ensure(vertices, per_vertex, &format!("{name} : sommets"))?;

    let positions = (0..vertices)
        .map(|_| r.vec3().map(from_file_axes))
        .collect::<ReadResult<Vec<_>>>()?;
    let normals = (0..vertices)
        .map(|_| r.vec3().map(from_file_axes))
        .collect::<ReadResult<Vec<_>>>()?;
    let tangents = (0..vertices)
        .map(|_| r.vec4().map(|t| from_file_axes(t.truncate()).extend(t.w)))
        .collect::<ReadResult<Vec<_>>>()?;
    let uvs = (0..uv_sets)
        .map(|_| {
            (0..vertices)
                .map(|_| r.vec2().map(|uv| Vec2::new(uv.x, 1.0 - uv.y)))
                .collect::<ReadResult<Vec<_>>>()
        })
        .collect::<ReadResult<Vec<_>>>()?;

    let mut joints = vec![Vec::new(); vertices];
    let mut weights_per_vertex = vec![Vec::new(); vertices];
    if influences > 0 {
        for vertex_joints in &mut joints {
            for _ in 0..influences {
                vertex_joints.push(r.u16()?);
            }
        }
        for vertex_weights in &mut weights_per_vertex {
            for _ in 0..influences {
                vertex_weights.push(r.f32()?);
            }
        }
    }
    let mut influences_per_vertex = Vec::with_capacity(vertices);
    for (vertex, (js, ws)) in joints.iter().zip(&weights_per_vertex).enumerate() {
        let mut list = Vec::new();
        for (&joint, &weight) in js.iter().zip(ws) {
            if joint == NO_BONE || weight <= 0.0 {
                continue;
            }
            if usize::from(joint) >= bone_count {
                return r.error(format!(
                    "{name} : sommet {vertex} lié à l'os {joint} inexistant"
                ));
            }
            list.push((joint, weight));
        }
        influences_per_vertex.push(list);
    }

    let colors = [
        (0..vertices)
            .map(|_| r.vec4())
            .collect::<ReadResult<Vec<_>>>()?,
        (0..vertices)
            .map(|_| r.vec4())
            .collect::<ReadResult<Vec<_>>>()?,
    ];

    r.ensure(triangle_count, 12, &format!("{name} : triangles"))?;
    let mut triangles = Vec::with_capacity(triangle_count);
    for triangle in 0..triangle_count {
        let mut indices = [0u32; 3];
        for index in &mut indices {
            let value = r.i32()?;
            match usize::try_from(value) {
                Ok(v) if v < vertices => *index = v as u32,
                _ => {
                    return r.error(format!(
                        "{name} : triangle {triangle} vers le sommet {value} inexistant"
                    ));
                }
            }
        }
        triangles.push(indices);
    }

    Ok(Mesh {
        name,
        material,
        positions,
        normals,
        tangents,
        uvs,
        influences: influences_per_vertex,
        colors,
        triangles,
    })
}

/// Écriture au format DataTool, pour les tests : l'exact inverse de la
/// lecture, axes et UV compris.
#[cfg(test)]
pub mod write {
    use super::*;

    fn string(out: &mut Vec<u8>, text: &str) {
        let mut length = text.len();
        loop {
            let mut byte = (length & 0x7f) as u8;
            length >>= 7;
            if length != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if length == 0 {
                break;
            }
        }
        out.extend_from_slice(text.as_bytes());
    }

    fn floats(out: &mut Vec<u8>, values: &[f32]) {
        for v in values {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }

    /// `bones` : (nom, parent, translation, euler xyz) ; échelle 1.
    pub fn model(bones: &[(&str, i16, Vec3, Vec3)], meshes: &[Mesh]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        string(&mut out, "");
        string(&mut out, "test");
        out.extend_from_slice(&0x1234u32.to_le_bytes());
        out.extend_from_slice(&(bones.len() as u16).to_le_bytes());
        out.extend_from_slice(&(meshes.len() as u32).to_le_bytes());
        out.extend_from_slice(&0i32.to_le_bytes());
        for (name, parent, translation, euler) in bones {
            string(&mut out, name);
            out.extend_from_slice(&parent.to_le_bytes());
            floats(&mut out, &translation.to_array());
            floats(&mut out, &[1.0, 1.0, 1.0]);
            floats(&mut out, &euler.to_array());
        }
        for mesh in meshes {
            let influences = mesh.influences.iter().map(Vec::len).max().unwrap_or(0);
            string(&mut out, &mesh.name);
            out.extend_from_slice(&mesh.material.to_le_bytes());
            out.push(mesh.uvs.len() as u8);
            out.extend_from_slice(&(mesh.positions.len() as i32).to_le_bytes());
            out.extend_from_slice(&(mesh.triangles.len() as i32).to_le_bytes());
            out.push(influences as u8);
            let to_file = |v: Vec3| [v.x, -v.z, v.y];
            for p in &mesh.positions {
                floats(&mut out, &to_file(*p));
            }
            for n in &mesh.normals {
                floats(&mut out, &to_file(*n));
            }
            for t in &mesh.tangents {
                let [x, y, z] = to_file(t.truncate());
                floats(&mut out, &[x, y, z, t.w]);
            }
            for set in &mesh.uvs {
                for uv in set {
                    floats(&mut out, &[uv.x, 1.0 - uv.y]);
                }
            }
            if influences > 0 {
                for list in &mesh.influences {
                    for k in 0..influences {
                        let joint = list.get(k).map_or(NO_BONE, |(j, _)| *j);
                        out.extend_from_slice(&joint.to_le_bytes());
                    }
                }
                for list in &mesh.influences {
                    for k in 0..influences {
                        floats(&mut out, &[list.get(k).map_or(0.0, |(_, w)| *w)]);
                    }
                }
            }
            for set in &mesh.colors {
                for c in set {
                    floats(&mut out, &c.to_array());
                }
            }
            for triangle in &mesh.triangles {
                for index in triangle {
                    out.extend_from_slice(&(*index as i32).to_le_bytes());
                }
            }
        }
        out
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Quad de deux triangles, lié à deux os (racine et enfant).
    pub fn sample_mesh() -> Mesh {
        let positions = vec![
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(1.0, 2.0, 0.0),
            Vec3::new(0.0, 2.0, 0.0),
        ];
        Mesh {
            name: "Submesh_0.0000000000000ABC".to_owned(),
            material: 0xABC,
            normals: vec![Vec3::Z; 4],
            tangents: vec![Vec4::new(1.0, 0.0, 0.0, 1.0); 4],
            uvs: vec![vec![
                Vec2::new(0.0, 1.0),
                Vec2::new(1.0, 1.0),
                Vec2::new(1.0, 0.0),
                Vec2::new(0.0, 0.0),
            ]],
            influences: vec![
                vec![(0, 1.0)],
                vec![(0, 1.0)],
                vec![(1, 0.75), (0, 0.25)],
                vec![(1, 1.0)],
            ],
            colors: [vec![Vec4::ONE; 4], vec![Vec4::ZERO; 4]],
            triangles: vec![[0, 1, 2], [0, 2, 3]],
            positions,
        }
    }

    pub fn sample_file() -> Vec<u8> {
        write::model(
            &[
                ("bone_0001", -1, Vec3::ZERO, Vec3::ZERO),
                (
                    "bone_0002",
                    0,
                    Vec3::new(0.0, 1.0, 0.0),
                    Vec3::new(0.0, 0.0, 0.5),
                ),
            ],
            &[sample_mesh()],
        )
    }

    #[test]
    fn reads_back_what_datatool_writes() {
        let model = read(&sample_file()).unwrap();
        assert_eq!(model.name, "test");
        assert_eq!(model.guid, 0x1234);
        assert_eq!(model.bones.len(), 2);
        assert_eq!(model.bones[1].parent, Some(0));
        assert_eq!(model.bones[1].translation, Vec3::new(0.0, 1.0, 0.0));
        let mesh = &model.meshes[0];
        let expected = sample_mesh();
        assert_eq!(mesh.positions, expected.positions);
        assert_eq!(mesh.normals, expected.normals);
        assert_eq!(mesh.tangents, expected.tangents);
        assert_eq!(mesh.uvs, expected.uvs);
        assert_eq!(mesh.influences, expected.influences);
        assert_eq!(mesh.triangles, expected.triangles);
    }

    #[test]
    fn euler_angles_use_fixed_axes_x_then_y_then_z() {
        let angles = Vec3::new(0.3, -0.7, 1.1);
        let expected = Quat::from_rotation_z(angles.z)
            * Quat::from_rotation_y(angles.y)
            * Quat::from_rotation_x(angles.x);
        assert!(euler_xyz_static(angles).abs_diff_eq(expected, 1e-6));
    }

    #[test]
    fn rejects_bad_versions_truncation_and_bad_indices() {
        let mut file = sample_file();
        file[0] = 3;
        assert!(matches!(
            read(&file),
            Err(OwmdlError::Version { major: 3, .. })
        ));

        let file = sample_file();
        assert!(read(&file[..file.len() - 1]).is_err());

        let mut extra = sample_file();
        extra.push(0);
        assert!(read(&extra).is_err());

        let mut bad = sample_mesh();
        bad.triangles[1] = [0, 2, 9];
        let file = write::model(&[("bone_0001", -1, Vec3::ZERO, Vec3::ZERO)], &[bad]);
        assert!(read(&file).is_err());
    }

    #[test]
    fn corrupt_counts_do_not_allocate_huge_buffers() {
        let mut file = sample_file();
        // Nombre de sommets du premier maillage remplacé par i32::MAX.
        let name_len = sample_mesh().name.len();
        let header = 4 + 1 + 1 + 4 + 4 + 2 + 4 + 4;
        let bones = 2 * (1 + 9 + 2 + 36);
        let vertex_count = header + 1 + 4 + bones + 1 + name_len + 8 + 1;
        file[vertex_count..vertex_count + 4].copy_from_slice(&i32::MAX.to_le_bytes());
        assert!(read(&file).is_err());
    }
}
