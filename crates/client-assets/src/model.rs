// SPDX-License-Identifier: MIT
//! Lecture d'un modèle de paquet (`model.glb`) en maillage prêt pour le GPU.
//!
//! Tous les maillages de la scène sont aplatis en un seul tampon de sommets
//! et d'indices, dans le repère du modèle (glTF : Y vers le haut, mètres) :
//! un seul appel de dessin suffit. Les maillages avec squelette sont posés
//! dans leur pose de référence, calculée comme le ferait le GPU
//! (`Σ poids · global(os) · inverse_bind(os)`), ce qui donne la bonne forme
//! quel que soit l'outil qui a produit le fichier.
//!
//! Pas encore de textures ni d'animation : chaque sommet porte la couleur de
//! base de son matériau.

use glam::{Mat3, Mat4, Vec3};
use gltf::Gltf;

/// Sommet tel qu'envoyé au GPU : 9 `f32`, 36 octets.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    /// Couleur de base du matériau, linéaire.
    pub color: [f32; 3],
}

impl Vertex {
    /// Taille d'un sommet en octets.
    pub const SIZE: usize = 36;
}

/// Maillage complet d'un modèle.
#[derive(Clone, Debug, Default)]
pub struct ModelMesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// Boîte englobante : coins minimum et maximum.
    pub bounds: [[f32; 3]; 2],
}

impl ModelMesh {
    /// Sommets en octets (petit-boutiste), dans l'ordre de [`Vertex`].
    pub fn vertex_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.vertices.len() * Vertex::SIZE);
        for vertex in &self.vertices {
            for value in vertex
                .position
                .iter()
                .chain(&vertex.normal)
                .chain(&vertex.color)
            {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        bytes
    }

    /// Indices en octets (petit-boutiste).
    pub fn index_bytes(&self) -> Vec<u8> {
        self.indices.iter().flat_map(|i| i.to_le_bytes()).collect()
    }

    /// Centre et rayon de la sphère qui contient la boîte englobante.
    pub fn bounding_sphere(&self) -> ([f32; 3], f32) {
        let [min, max] = self.bounds.map(Vec3::from);
        let center = (min + max) * 0.5;
        (center.into(), (max - center).length())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("glTF illisible : {0}")]
    Gltf(#[from] gltf::Error),
    #[error("le modèle ne contient aucun triangle")]
    Empty,
    #[error("le maillage « {0} » a des données invalides : {1}")]
    Invalid(String, &'static str),
    #[error("le modèle dépasse la limite de {0} sommets")]
    TooLarge(usize),
}

/// Nom du modèle dans un paquet (voir `promethee-pack`).
pub const MODEL_FILE: &str = "model.glb";

/// Limite de sommets d'un modèle : au-delà, le fichier est refusé.
pub const MAX_VERTICES: usize = 4_000_000;

/// Gris neutre pour les primitives sans matériau.
const DEFAULT_COLOR: [f32; 3] = [0.8, 0.8, 0.8];

/// Lit un `.glb` autonome (le format des paquets).
pub fn load_glb(bytes: &[u8]) -> Result<ModelMesh, ModelError> {
    let gltf = Gltf::from_slice(bytes)?;
    let blob = gltf.blob.as_deref();
    let document = &gltf.document;

    let globals = global_transforms(document);
    let mut mesh = ModelMesh::default();

    for node in document.nodes() {
        let Some(node_mesh) = node.mesh() else {
            continue;
        };
        let name = node_mesh.name().unwrap_or("sans nom").to_owned();
        // Matrices par os en pose de référence, ou transformation du nœud.
        let skin_matrices: Option<Vec<Mat4>> = node.skin().map(|skin| {
            let inverse: Vec<Mat4> = skin
                .reader(|buffer| buffer_data(buffer, blob))
                .read_inverse_bind_matrices()
                .map(|m| m.map(|m| Mat4::from_cols_array_2d(&m)).collect())
                .unwrap_or_default();
            skin.joints()
                .enumerate()
                .map(|(i, joint)| {
                    globals[joint.index()] * inverse.get(i).copied().unwrap_or(Mat4::IDENTITY)
                })
                .collect()
        });
        let node_matrix = globals[node.index()];

        for primitive in node_mesh.primitives() {
            if primitive.mode() != gltf::mesh::Mode::Triangles {
                continue;
            }
            let reader = primitive.reader(|buffer| buffer_data(buffer, blob));
            let Some(positions) = reader.read_positions() else {
                continue;
            };
            let positions: Vec<[f32; 3]> = positions.collect();
            let count = positions.len();
            if mesh.vertices.len() + count > MAX_VERTICES {
                return Err(ModelError::TooLarge(MAX_VERTICES));
            }
            let normals: Vec<[f32; 3]> = match reader.read_normals() {
                Some(normals) => normals.collect(),
                None => vec![[0.0, 1.0, 0.0]; count],
            };
            if normals.len() != count {
                return Err(ModelError::Invalid(
                    name,
                    "autant de normales que de positions",
                ));
            }
            let base = primitive
                .material()
                .pbr_metallic_roughness()
                .base_color_factor();
            let color = if primitive.material().index().is_some() {
                [base[0], base[1], base[2]]
            } else {
                DEFAULT_COLOR
            };

            // Matrice de chaque sommet : skinning en pose de référence ou nœud.
            let per_vertex: Option<Vec<Mat4>> = match &skin_matrices {
                Some(matrices) => {
                    let joints = reader
                        .read_joints(0)
                        .map(|j| j.into_u16().collect::<Vec<_>>());
                    let weights = reader
                        .read_weights(0)
                        .map(|w| w.into_f32().collect::<Vec<_>>());
                    match (joints, weights) {
                        (Some(joints), Some(weights))
                            if joints.len() == count && weights.len() == count =>
                        {
                            Some(skinned_matrices(&joints, &weights, matrices, node_matrix))
                        }
                        _ => None,
                    }
                }
                None => None,
            };

            let first = u32::try_from(mesh.vertices.len())
                .map_err(|_| ModelError::TooLarge(MAX_VERTICES))?;
            for (i, (position, normal)) in positions.iter().zip(&normals).enumerate() {
                let matrix = per_vertex.as_ref().map_or(node_matrix, |m| m[i]);
                let p = matrix.transform_point3(Vec3::from(*position));
                let n = (normal_matrix(matrix) * Vec3::from(*normal)).normalize_or(Vec3::Y);
                if !p.is_finite() {
                    return Err(ModelError::Invalid(name, "positions finies"));
                }
                mesh.vertices.push(Vertex {
                    position: p.into(),
                    normal: n.into(),
                    color,
                });
            }

            match reader.read_indices() {
                Some(indices) => {
                    let start = mesh.indices.len();
                    for index in indices.into_u32() {
                        if index as usize >= count {
                            return Err(ModelError::Invalid(name, "indices dans les bornes"));
                        }
                        mesh.indices.push(first + index);
                    }
                    if (mesh.indices.len() - start) % 3 != 0 {
                        return Err(ModelError::Invalid(name, "un multiple de 3 indices"));
                    }
                }
                None => {
                    let triangles = count - count % 3;
                    mesh.indices.extend(first..first + triangles as u32);
                }
            }
        }
    }

    if mesh.indices.is_empty() {
        return Err(ModelError::Empty);
    }
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for vertex in &mesh.vertices {
        min = min.min(vertex.position.into());
        max = max.max(vertex.position.into());
    }
    mesh.bounds = [min.into(), max.into()];
    Ok(mesh)
}

fn buffer_data<'a>(buffer: gltf::Buffer<'_>, blob: Option<&'a [u8]>) -> Option<&'a [u8]> {
    match buffer.source() {
        gltf::buffer::Source::Bin => blob,
        // Les paquets sont autonomes : promethee-pack refuse les URI externes.
        gltf::buffer::Source::Uri(_) => None,
    }
}

/// Transformation globale de chaque nœud (scène par défaut, sinon toutes).
fn global_transforms(document: &gltf::Document) -> Vec<Mat4> {
    let mut globals = vec![Mat4::IDENTITY; document.nodes().len()];
    let mut stack: Vec<(gltf::Node<'_>, Mat4)> = match document.default_scene() {
        Some(scene) => scene.nodes().map(|n| (n, Mat4::IDENTITY)).collect(),
        None => {
            // Sans scène : les racines sont les nœuds qui ne sont l'enfant de personne.
            let mut is_child = vec![false; globals.len()];
            for node in document.nodes() {
                for child in node.children() {
                    is_child[child.index()] = true;
                }
            }
            document
                .nodes()
                .filter(|n| !is_child[n.index()])
                .map(|n| (n, Mat4::IDENTITY))
                .collect()
        }
    };
    let mut visited = vec![false; globals.len()];
    while let Some((node, parent)) = stack.pop() {
        if std::mem::replace(&mut visited[node.index()], true) {
            continue; // graphe malformé (cycle ou nœud partagé)
        }
        let global = parent * Mat4::from_cols_array_2d(&node.transform().matrix());
        globals[node.index()] = global;
        stack.extend(node.children().map(|child| (child, global)));
    }
    globals
}

fn skinned_matrices(
    joints: &[[u16; 4]],
    weights: &[[f32; 4]],
    matrices: &[Mat4],
    fallback: Mat4,
) -> Vec<Mat4> {
    joints
        .iter()
        .zip(weights)
        .map(|(joints, weights)| {
            let mut sum = Mat4::ZERO;
            let mut total = 0.0;
            for (&joint, &weight) in joints.iter().zip(weights) {
                if weight > 0.0
                    && let Some(matrix) = matrices.get(joint as usize)
                {
                    sum += *matrix * weight;
                    total += weight;
                }
            }
            if total > 1e-6 {
                sum * (1.0 / total)
            } else {
                fallback
            }
        })
        .collect()
}

fn normal_matrix(matrix: Mat4) -> Mat3 {
    let linear = Mat3::from_mat4(matrix);
    if linear.determinant().abs() > 1e-12 {
        linear.inverse().transpose()
    } else {
        linear
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mannequin() -> Vec<u8> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/test/mannequin/mannequin.glb"
        );
        std::fs::read(path).expect("mannequin de test")
    }

    #[test]
    fn loads_the_test_mannequin_in_bind_pose() {
        let mesh = load_glb(&mannequin()).expect("mannequin lisible");
        assert!(mesh.vertices.len() > 100, "{} sommets", mesh.vertices.len());
        assert_eq!(mesh.indices.len() % 3, 0);
        let [min, max] = mesh.bounds;
        let height = max[1] - min[1];
        // Un humanoïde debout d'environ 1,8 m, pieds au sol, Y vers le haut.
        assert!((1.5..2.2).contains(&height), "hauteur {height}");
        assert!(min[1].abs() < 0.1, "pieds en {}", min[1]);
        assert!(max[0] - min[0] < height, "plus large que haut");
        for vertex in &mesh.vertices {
            let length = Vec3::from(vertex.normal).length();
            assert!((length - 1.0).abs() < 1e-3, "normale de longueur {length}");
        }
        assert_eq!(
            mesh.vertex_bytes().len(),
            mesh.vertices.len() * Vertex::SIZE
        );
        assert_eq!(mesh.index_bytes().len(), mesh.indices.len() * 4);
    }

    #[test]
    fn rejects_garbage_and_empty_models() {
        assert!(matches!(load_glb(b"pas un glb"), Err(ModelError::Gltf(_))));
        let empty = br#"{"asset":{"version":"2.0"}}"#;
        assert!(matches!(load_glb(empty), Err(ModelError::Empty)));
    }

    #[test]
    fn skinning_weights_are_normalised_and_fall_back() {
        let a = Mat4::from_translation(Vec3::X);
        let b = Mat4::from_translation(Vec3::Y);
        let m = skinned_matrices(
            &[[0, 1, 0, 0], [0, 0, 0, 0]],
            &[[1.0, 1.0, 0.0, 0.0], [0.0; 4]],
            &[a, b],
            Mat4::IDENTITY,
        );
        let p = m[0].transform_point3(Vec3::ZERO);
        assert!((p - Vec3::new(0.5, 0.5, 0.0)).length() < 1e-6);
        assert_eq!(m[1], Mat4::IDENTITY);
    }
}
