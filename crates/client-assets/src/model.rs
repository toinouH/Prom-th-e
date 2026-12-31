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
//! Un héros ([`load_glb`]) porte la couleur de base de ses matériaux dans
//! ses sommets. Une carte ([`load_glb_scene`]) garde ses matériaux à part :
//! une même géométrie peut y être habillée différemment d'une instance à
//! l'autre, et les textures de couleur (DDS) sont lues avec elle.
//!
//! Un héros humanoïde garde un squelette simplifié ([`rig`]), qui sert
//! à l'animer ; si le paquet a les animations attendues (`idle`, `run_0` à
//! `run_7`), il garde son squelette complet ([`crate::skeleton`]).

use glam::{Mat3, Mat4, Quat, Vec3};
use gltf::Gltf;

use std::sync::Arc;

use crate::rig::{self, Joint, Rig};
use crate::skeleton::{Armature, Bone, Local, Points, Skeleton, Tracks};
use crate::texture::{DDS_MIME, TextureData};

/// Sommet tel qu'envoyé au GPU : 14 `f32` et 4 octets signés, 60 octets.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    /// Couleur de base du matériau, linéaire (blanc dans une carte : la
    /// couleur vient alors du matériau de l'instance).
    pub color: [f32; 3],
    /// Coordonnées de texture (`TEXCOORD_0`, origine en haut à gauche).
    pub uv: [f32; 2],
    /// Alpha de la couleur de sommets (`COLOR_0`), 1 sans couleurs : poids
    /// d'une couche posée sur une autre (voir `PartMaterial::overlay`).
    pub weight: f32,
    /// Second jeu de coordonnées (`TEXCOORD_1`, repli sur le jeu 0) : sert à
    /// l'occlusion ambiante de certains matériaux.
    pub uv1: [f32; 2],
    /// Tangente (`TANGENT`, sens de U croissant) et sens de la bitangente,
    /// en octets signés normalisés ; nulle sans tangentes (pas de relief).
    pub tangent: [i8; 4],
}

impl Vertex {
    /// Taille d'un sommet en octets.
    pub const SIZE: usize = 60;
}

/// Plage d'indices d'une primitive glTF : l'unité qui reçoit un matériau.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeshPart {
    pub first_index: u32,
    pub index_count: u32,
}

/// Maillage complet d'un modèle.
#[derive(Clone, Debug, Default)]
pub struct ModelMesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// Une partie par primitive, dans l'ordre du fichier.
    pub parts: Vec<MeshPart>,
    /// Boîte englobante : coins minimum et maximum.
    pub bounds: [[f32; 3]; 2],
    /// Squelette d'un humanoïde ; [`Vertex::uv1`] porte alors les segments
    /// (ou os, avec un squelette complet) et poids de chaque sommet ([`rig::pack`]).
    pub rig: Option<Rig>,
    /// Os et animations d'un modèle qui n'est pas un humain entier (arme, bras,
    /// robot flottant) ; [`Vertex::uv1`] porte alors les os.
    pub armature: Option<Arc<Armature>>,
    /// Écrans d'une arme : partie, et nom (`extras.owScreen` du matériau).
    pub screens: Vec<(usize, String)>,
}

impl ModelMesh {
    /// Peut être affiché dans une pose : ses sommets désignent leurs os.
    pub fn posable(&self) -> bool {
        self.rig.is_some() || self.armature.is_some()
    }

    /// Sommets en octets (petit-boutiste), dans l'ordre de [`Vertex`].
    pub fn vertex_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.vertices.len() * Vertex::SIZE);
        for vertex in &self.vertices {
            for value in vertex
                .position
                .iter()
                .chain(&vertex.normal)
                .chain(&vertex.color)
                .chain(&vertex.uv)
                .chain(std::iter::once(&vertex.weight))
                .chain(&vertex.uv1)
            {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            bytes.extend(vertex.tangent.map(|c| c as u8));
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
/// Arme d'un héros, et ses bras à la première personne (facultatifs).
pub const WEAPON_FILE: &str = "weapon.glb";
pub const ARMS_FILE: &str = "arms.glb";
/// Projectile d'un héros, et dossier des textures de ses effets (DDS).
pub const ROCKET_FILE: &str = "rocket.glb";
pub const EFFECTS_FOLDER: &str = "effects";
/// Début du nom des nœuds qui sont des points d'attache.
const POINT: &str = "hardpoint_";

/// Limite de sommets d'un modèle : au-delà, le fichier est refusé.
pub const MAX_VERTICES: usize = 4_000_000;

/// Gris neutre pour les primitives sans matériau.
const DEFAULT_COLOR: [f32; 3] = [0.8, 0.8, 0.8];

/// Lit un `.glb` autonome (le format des paquets).
pub fn load_glb(bytes: &[u8]) -> Result<ModelMesh, ModelError> {
    load_glb_textured(bytes).map(|(mesh, _)| mesh)
}

/// Comme [`load_glb`], avec la texture de couleur (DDS embarqué) de chaque
/// partie du maillage, quand le paquet en a une.
pub fn load_glb_textured(
    bytes: &[u8],
) -> Result<(ModelMesh, Vec<Option<TextureData>>), ModelError> {
    load(bytes, true)
}

/// Comme [`load_glb_textured`], pour l'arme ou les bras d'un héros : ses os et
/// ses animations sont gardés tels quels ([`ModelMesh::armature`]).
pub fn load_glb_gear(bytes: &[u8]) -> Result<(ModelMesh, Vec<Option<TextureData>>), ModelError> {
    load(bytes, false)
}

fn load(bytes: &[u8], person: bool) -> Result<(ModelMesh, Vec<Option<TextureData>>), ModelError> {
    let gltf = Gltf::from_slice(bytes)?;
    let blob = gltf.blob.as_deref();
    let document = &gltf.document;

    let globals = global_transforms(document);
    let mut mesh = ModelMesh::default();
    let mut textures = Vec::new();
    let mut cache = std::collections::HashMap::new();

    // Squelette simplifié, ou complet s'il y a des animations : celui de la
    // première peau.
    let rigged = document.skins().next().and_then(|skin| {
        let nodes: Vec<usize> = skin.joints().map(|joint| joint.index()).collect();
        let mut parents = std::collections::HashMap::new();
        for node in document.nodes() {
            parents.extend(node.children().map(|child| (child.index(), node.index())));
        }
        let joints: Vec<Joint> = nodes
            .iter()
            .map(|node| Joint {
                parent: parents
                    .get(node)
                    .and_then(|parent| nodes.iter().position(|n| n == parent)),
                position: globals[*node].transform_point3(Vec3::ZERO),
            })
            .collect();
        // Au-delà, un sommet ne pourrait pas désigner son os.
        let small = joints.len() <= rig::MAX_MATRICES;
        let whole = |segments: &[u8]| {
            let bones = small.then_some(segments)?;
            armature(document, blob, &globals, &nodes, &joints, bones)
        };
        let every = (0..).take(joints.len()).collect();
        let matrices: Vec<u16> = if person {
            if let Some((mut rig, segments)) = Rig::find(&joints) {
                rig.skeleton = whole(&segments).filter(moves).and_then(Skeleton::new);
                let full = rig.skeleton.is_some();
                mesh.rig = Some(rig);
                if full {
                    every
                } else {
                    segments.into_iter().map(u16::from).collect()
                }
            } else {
                // Pas un humain (robot flottant) : seulement ses animations.
                let bones = whole(&vec![0; joints.len()]);
                let bones = bones.filter(|bones| bones.clips.contains_key("idle"));
                mesh.armature = Some(Arc::new(bones?));
                every
            }
        } else {
            mesh.armature = Some(Arc::new(whole(&vec![0; joints.len()])?));
            every
        };
        let segments: std::collections::HashMap<usize, u16> =
            nodes.into_iter().zip(matrices).collect();
        Some(segments)
    });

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
            let (parts, first) = (mesh.parts.len(), mesh.vertices.len());
            push_primitive(
                &mut mesh,
                &primitive,
                blob,
                &name,
                skin_matrices.as_deref(),
                node_matrix,
                None,
                0,
            )?;
            if let Some(segments) = &rigged {
                let of_joint: Vec<u16> = node.skin().map_or_else(Vec::new, |skin| {
                    let segment = |joint: gltf::Node<'_>| segments.get(&joint.index()).copied();
                    skin.joints().map(|j| segment(j).unwrap_or(0)).collect()
                });
                bind(&mut mesh.vertices[first..], &primitive, blob, &of_joint);
            }
            if mesh.parts.len() > parts {
                if let Some(name) = screen(&primitive.material()) {
                    mesh.screens.push((parts, name));
                }
                textures.push(base_color_texture(&primitive.material(), blob, &mut cache));
            }
        }
    }

    finish(mesh).map(|mesh| (mesh, textures))
}

/// Nom de l'écran que porte ce matériau, si c'en est un.
fn screen(material: &gltf::Material<'_>) -> Option<String> {
    let extras: serde_json::Value = serde_json::from_str(material.extras().as_ref()?.get()).ok()?;
    Some(extras.get("owScreen")?.as_str()?.to_owned())
}

/// Instances au plus dans une scène (garde-fou).
pub const MAX_INSTANCES: usize = 500_000;

/// Matériau d'une carte : pour l'instant, sa texture de couleur.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SceneMaterial {
    /// Nom du matériau glTF (chemin du matériau dans l'export).
    pub name: String,
    /// Indice dans [`SceneModel::textures`].
    pub base_color: Option<usize>,
    /// Masque d'opacité (`extras.owOpacityTexture`) : indice dans
    /// [`SceneModel::textures`] ; la partie est découpée selon son premier
    /// canal.
    pub opacity: Option<usize>,
    /// Canal du masque qui porte l'opacité (`extras.owOpacityChannel`,
    /// 0 = rouge par défaut).
    pub opacity_channel: u8,
    /// Seconde couche de couleur (`extras.owLayerTexture`), mêlée à la
    /// couleur de base par l'alpha des couleurs de sommet (1 : base,
    /// 0 : seconde couche).
    pub layer: Option<usize>,
    /// Opacité d'une surface translucide (`alphaMode` `BLEND`, alpha du
    /// facteur de couleur) ; `None` : opaque.
    pub translucent: Option<f32>,
    /// Mélange additif (`extras.owBlend` = `additive`) : hologrammes, cônes
    /// de lumière ; la couleur s'ajoute à ce qu'il y a derrière.
    pub additive: bool,
    /// Teinte multipliée à la couleur (`extras.owTint`, peut dépasser 1).
    pub tint: Option<[f32; 3]>,
    /// Index du shader du jeu (`extras.owShader`), si l'importeur l'a noté.
    pub shader: Option<u32>,
    /// Règles d'un volume de collision (`extras.owVolume`, bits de
    /// `promethee_sim::collision::flags`) : surface invisible en jeu. 0 sinon.
    pub volume: u8,
    /// Occlusion ambiante (`occlusionTexture`, jeu d'UV 0 ou 1) :
    /// indice dans [`SceneModel::textures`], valeur dans le canal rouge.
    pub occlusion: Option<usize>,
    /// L'occlusion lit le second jeu d'UV ([`Vertex::uv1`]).
    pub occlusion_uv1: bool,
    /// Relief (`normalTexture`, premier jeu d'UV) : indice dans
    /// [`SceneModel::textures`]. X vers U croissant et Y vers le haut de la
    /// texture, comme en glTF ; Z est à reconstruire (BC5).
    pub normals: Option<usize>,
    /// Surface (`extras.owSurfaceTexture`, premier jeu d'UV) : indice dans
    /// [`SceneModel::textures`]. Rouge = réflectance puis métal, vert =
    /// brillance : pas la disposition de glTF, d'où cette extension maison.
    pub surface: Option<usize>,
}

/// Une lumière de la carte (extension `KHR_lights_punctual`).
#[derive(Clone, Debug, PartialEq)]
pub struct SceneLight {
    /// Position dans le repère de la scène.
    pub position: Vec3,
    /// Orientation dans le repère de la scène.
    pub rotation: Quat,
    /// Couleur × intensité, en valeurs du jeu (`extras.owColor` ×
    /// `extras.owIntensity`) si l'importeur les a notées, sinon couleur ×
    /// intensité glTF. L'échelle est inconnue : le rendu la règle.
    pub radiance: [f32; 3],
    /// Demi-angle du cône en radians (lumière à cône), `None` : ponctuelle.
    pub cone: Option<f32>,
    /// Lumière « frustum » du jeu (`extras.owKind` = 1).
    pub projected: bool,
    /// Texture de projection (`extras.owProjection`) : indice dans
    /// [`SceneModel::textures`].
    pub projection: Option<usize>,
}

/// Une géométrie habillée : un maillage glTF.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    /// Nom du maillage glTF (chemin du modèle dans l'export).
    pub name: String,
    /// Indice dans [`SceneModel::meshes`].
    pub mesh: usize,
    /// Matériau de chaque partie du maillage (indice dans `materials`).
    pub materials: Vec<Option<usize>>,
}

/// Modèle à plusieurs instances : une carte. Les géométries distinctes sont
/// lues une fois ; chaque maillage glTF devient un [`Look`] (une géométrie
/// et ses matériaux), chaque nœud qui le porte une instance.
#[derive(Clone, Debug, Default)]
pub struct SceneModel {
    pub meshes: Vec<ModelMesh>,
    pub looks: Vec<Look>,
    pub materials: Vec<SceneMaterial>,
    pub textures: Vec<TextureData>,
    /// Textures illisibles ou d'un format non pris en charge (ignorées).
    pub skipped_textures: usize,
    /// Primitives qui ont un second jeu de coordonnées de texture.
    pub second_uv_set: usize,
    /// (indice dans `looks`, repère du maillage → repère de la scène)
    pub instances: Vec<(usize, Mat4)>,
    /// Lumières placées.
    pub lights: Vec<SceneLight>,
    /// Matériaux dont l'occlusion lit un jeu d'UV au-delà du second
    /// (non pris en charge : occlusion ignorée).
    pub skipped_occlusion: usize,
}

/// Triangle traversé par une verticale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Surface {
    /// Hauteur du point traversé.
    pub y: f32,
    /// Face tournée vers le haut (un sol), sinon vers le bas (un plafond).
    pub up: bool,
    /// Instance (indice dans `instances`) et partie du maillage touchées.
    pub instance: usize,
    pub part: usize,
}

impl SceneModel {
    /// Triangles traversés par la verticale `(x, z)`, de bas en haut.
    pub fn hits(&self, x: f32, z: f32) -> Vec<Surface> {
        let mut hits = Vec::new();
        for (instance, &(look, transform)) in self.instances.iter().enumerate() {
            let mesh = &self.meshes[self.looks[look].mesh];
            // Rejet rapide : la verticale doit traverser la boîte englobante
            // (ses 8 coins transformés).
            let [min, max] = mesh.bounds.map(Vec3::from);
            let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
            for corner in 0..8 {
                let c = Vec3::new(
                    if corner & 1 == 0 { min.x } else { max.x },
                    if corner & 2 == 0 { min.y } else { max.y },
                    if corner & 4 == 0 { min.z } else { max.z },
                );
                let world = transform.transform_point3(c);
                lo = lo.min(world);
                hi = hi.max(world);
            }
            if x < lo.x || x > hi.x || z < lo.z || z > hi.z {
                continue;
            }
            for (t, triangle) in mesh.indices.as_chunks::<3>().0.iter().enumerate() {
                let [a, b, c] = triangle.map(|i| {
                    transform.transform_point3(Vec3::from(mesh.vertices[i as usize].position))
                });
                if let Some(y) = vertical_hit(a, b, c, x, z) {
                    let first = (t * 3) as u32;
                    let part = mesh
                        .parts
                        .iter()
                        .position(|p| {
                            (p.first_index..p.first_index + p.index_count).contains(&first)
                        })
                        .unwrap_or(0);
                    // Orientation d'après les normales des sommets (celles du
                    // jeu), plus sûres que le sens de parcours des sommets.
                    let normal: Vec3 = triangle
                        .iter()
                        .map(|i| Vec3::from(mesh.vertices[*i as usize].normal))
                        .sum();
                    let up = transform.transform_vector3(normal).y > 0.0;
                    hits.push(Surface {
                        y,
                        up,
                        instance,
                        part,
                    });
                }
            }
        }
        hits.sort_by(|a, b| a.y.total_cmp(&b.y));
        hits
    }

    /// Hauteur du premier triangle sous `(x, z)`, en descendant depuis `from`.
    pub fn ground_below(&self, x: f32, z: f32, from: f32) -> Option<f32> {
        self.hits(x, z)
            .into_iter()
            .rev()
            .map(|s| s.y)
            .find(|y| *y <= from)
    }

    /// Sol où apparaître en `(x, z)`, parmi les surfaces tournées vers le
    /// haut qui laissent au moins `clearance` mètres libres :
    ///
    /// 1. le plus haut sol **sous un plafond** (la surface suivante au-dessus
    ///    est tournée vers le bas) : l'intérieur d'un bâtiment plutôt que son
    ///    toit, et pas un dessous de terrain ;
    /// 2. sinon le plus haut sol à l'air libre.
    pub fn spawn_floor(&self, x: f32, z: f32, clearance: f32) -> Option<f32> {
        let hits = self.hits(x, z);
        let candidates: Vec<(f32, Option<Surface>)> = hits
            .iter()
            .enumerate()
            .filter(|(_, s)| s.up)
            .filter_map(|(i, s)| {
                let above = hits[i + 1..].iter().find(|a| a.y > s.y + 0.01).copied();
                above
                    .is_none_or(|a| a.y - s.y >= clearance)
                    .then_some((s.y, above))
            })
            .collect();
        let indoor = candidates
            .iter()
            .rev()
            .find(|(_, above)| above.is_some_and(|a| !a.up));
        indoor.or_else(|| candidates.last()).map(|(y, _)| *y)
    }

    pub fn vertex_count(&self) -> usize {
        self.instances
            .iter()
            .map(|(look, _)| self.meshes[self.looks[*look].mesh].vertices.len())
            .sum()
    }
}

/// Intersection de la verticale `(x, z)` avec un triangle : hauteur.
fn vertical_hit(a: Vec3, b: Vec3, c: Vec3, x: f32, z: f32) -> Option<f32> {
    let denominator = (b.z - c.z) * (a.x - c.x) + (c.x - b.x) * (a.z - c.z);
    if denominator.abs() < 1e-12 {
        return None; // triangle vertical
    }
    let u = ((b.z - c.z) * (x - c.x) + (c.x - b.x) * (z - c.z)) / denominator;
    let v = ((c.z - a.z) * (x - c.x) + (a.x - c.x) * (z - c.z)) / denominator;
    let w = 1.0 - u - v;
    (u >= 0.0 && v >= 0.0 && w >= 0.0).then_some(u * a.y + v * b.y + w * c.y)
}

/// Lit un `.glb` en gardant ses instances, ses matériaux et ses textures
/// (cartes).
pub fn load_glb_scene(bytes: &[u8]) -> Result<SceneModel, ModelError> {
    load_glb_scene_with(bytes, 0)
}

/// Comme [`load_glb_scene`], en lisant les coordonnées de texture du jeu
/// `uv_set` (`TEXCOORD_<n>`, repli sur le jeu 0 s'il manque).
pub fn load_glb_scene_with(bytes: &[u8], uv_set: u32) -> Result<SceneModel, ModelError> {
    let gltf = Gltf::from_slice(bytes)?;
    let blob = gltf.blob.as_deref();
    let document = &gltf.document;
    let globals = global_transforms(document);

    let mut scene = SceneModel::default();

    // Textures des matériaux (DDS embarqués), lues une fois par image.
    let mut texture_of: std::collections::HashMap<usize, Option<usize>> =
        std::collections::HashMap::new();
    let mut load_texture = |scene: &mut SceneModel, texture: gltf::Texture<'_>| {
        let image = texture.source();
        if let Some(index) = texture_of.get(&image.index()) {
            return *index;
        }
        let data = embedded(&image, blob);
        let index = match data {
            Some(data) => {
                scene.textures.push(data);
                Some(scene.textures.len() - 1)
            }
            None => {
                scene.skipped_textures += 1;
                None
            }
        };
        texture_of.insert(image.index(), index);
        index
    };
    for material in document.materials() {
        let base_color = material
            .pbr_metallic_roughness()
            .base_color_texture()
            .and_then(|info| load_texture(&mut scene, info.texture()));
        let extras: Option<serde_json::Value> = material
            .extras()
            .as_ref()
            .and_then(|raw| serde_json::from_str(raw.get()).ok());
        // Masque d'opacité (décalques) : texture désignée par l'importeur.
        let opacity = extras
            .as_ref()
            .and_then(|e| e.get("owOpacityTexture")?.as_u64())
            .and_then(|index| document.textures().nth(index as usize))
            .and_then(|texture| load_texture(&mut scene, texture));
        let opacity_channel = extras
            .as_ref()
            .and_then(|e| e.get("owOpacityChannel")?.as_u64())
            .map_or(0, |c| c.min(3) as u8);
        let layer = extras
            .as_ref()
            .and_then(|e| e.get("owLayerTexture")?.as_u64())
            .and_then(|index| document.textures().nth(index as usize))
            .and_then(|texture| load_texture(&mut scene, texture));
        let shader = extras
            .as_ref()
            .and_then(|extras| extras.get("owShader")?.as_u64())
            .and_then(|shader| u32::try_from(shader).ok());
        let volume = extras
            .as_ref()
            .and_then(|extras| extras.get("owVolume")?.as_u64())
            .and_then(|rules| u8::try_from(rules).ok())
            .unwrap_or(0);
        let translucent = (material.alpha_mode() == gltf::material::AlphaMode::Blend)
            .then(|| material.pbr_metallic_roughness().base_color_factor()[3].clamp(0.0, 1.0));
        let additive = extras
            .as_ref()
            .and_then(|e| e.get("owBlend")?.as_str().map(|b| b == "additive"))
            .unwrap_or(false);
        let tint = extras.as_ref().and_then(|e| {
            let values = e.get("owTint")?.as_array()?;
            let channel = |i: usize| Some(values.get(i)?.as_f64()? as f32);
            Some([channel(0)?, channel(1)?, channel(2)?])
        });
        let occlusion = material.occlusion_texture().and_then(|info| {
            if info.tex_coord() > 1 {
                scene.skipped_occlusion += 1;
                return None;
            }
            load_texture(&mut scene, info.texture())
        });
        let occlusion_uv1 = material
            .occlusion_texture()
            .is_some_and(|info| info.tex_coord() == 1);
        let surface = extras
            .as_ref()
            .and_then(|e| e.get("owSurfaceTexture")?.as_u64())
            .and_then(|index| document.textures().nth(index as usize))
            .and_then(|texture| load_texture(&mut scene, texture));
        let normals = material
            .normal_texture()
            .filter(|info| info.tex_coord() == 0)
            .and_then(|info| load_texture(&mut scene, info.texture()));
        scene.materials.push(SceneMaterial {
            normals,
            surface,
            occlusion,
            occlusion_uv1,
            name: material.name().unwrap_or("").to_owned(),
            base_color,
            opacity,
            opacity_channel,
            layer,
            translucent,
            additive,
            tint,
            shader,
            volume,
        });
    }

    // Géométries, reconnues à leurs accesseurs : plusieurs maillages glTF
    // (habillages) peuvent partager la même.
    let mut geometry_of: std::collections::HashMap<Vec<(usize, Option<usize>)>, Option<usize>> =
        std::collections::HashMap::new();
    let mut look_of = vec![None; document.meshes().len()];
    let mut total = 0usize;
    for gltf_mesh in document.meshes() {
        let signature: Vec<(usize, Option<usize>)> = gltf_mesh
            .primitives()
            .filter(|p| p.mode() == gltf::mesh::Mode::Triangles)
            .filter_map(|p| {
                let positions = p.get(&gltf::Semantic::Positions)?;
                Some((positions.index(), p.indices().map(|i| i.index())))
            })
            .collect();
        let geometry = match geometry_of.get(&signature) {
            Some(geometry) => *geometry,
            None => {
                let name = gltf_mesh.name().unwrap_or("sans nom").to_owned();
                let mut mesh = ModelMesh::default();
                for primitive in gltf_mesh.primitives() {
                    push_primitive(
                        &mut mesh,
                        &primitive,
                        blob,
                        &name,
                        None,
                        Mat4::IDENTITY,
                        Some([1.0; 3]),
                        uv_set,
                    )?;
                    if primitive.get(&gltf::Semantic::TexCoords(1)).is_some() {
                        scene.second_uv_set += 1;
                    }
                }
                total += mesh.vertices.len();
                if total > MAX_VERTICES {
                    return Err(ModelError::TooLarge(MAX_VERTICES));
                }
                let geometry = finish(mesh).ok().map(|mesh| {
                    scene.meshes.push(mesh);
                    scene.meshes.len() - 1
                });
                geometry_of.insert(signature, geometry);
                geometry
            }
        };
        if let Some(mesh) = geometry {
            let materials = gltf_mesh
                .primitives()
                .filter(|p| p.mode() == gltf::mesh::Mode::Triangles)
                .filter(|p| p.get(&gltf::Semantic::Positions).is_some())
                .map(|p| p.material().index())
                .collect();
            look_of[gltf_mesh.index()] = Some(scene.looks.len());
            scene.looks.push(Look {
                name: gltf_mesh.name().unwrap_or("").to_owned(),
                mesh,
                materials,
            });
        }
    }
    // Lumières : position et orientation du nœud qui les porte.
    for node in document.nodes() {
        let Some(light) = node.light() else { continue };
        if scene.lights.len() >= MAX_INSTANCES {
            break;
        }
        let (_, rotation, position) = globals[node.index()].to_scale_rotation_translation();
        let extras: Option<serde_json::Value> = light
            .extras()
            .as_ref()
            .and_then(|raw| serde_json::from_str(raw.get()).ok());
        let number = |key: &str| extras.as_ref().and_then(|e| e.get(key)?.as_f64());
        let own_color = extras.as_ref().and_then(|e| {
            let values = e.get("owColor")?.as_array()?;
            let channel = |i: usize| Some(values.get(i)?.as_f64()? as f32);
            Some([channel(0)?, channel(1)?, channel(2)?])
        });
        let radiance = match (own_color, number("owIntensity")) {
            (Some(color), Some(intensity)) => color.map(|c| c * intensity as f32),
            _ => light.color().map(|c| c * light.intensity()),
        };
        if !radiance.iter().all(|c| c.is_finite()) || !position.is_finite() {
            continue;
        }
        let cone = match light.kind() {
            gltf::khr_lights_punctual::Kind::Spot {
                outer_cone_angle, ..
            } => Some(outer_cone_angle),
            _ => None,
        };
        let projection = number("owProjection")
            .and_then(|index| document.textures().nth(index as usize))
            .and_then(|texture| load_texture(&mut scene, texture));
        scene.lights.push(SceneLight {
            position,
            rotation,
            radiance: radiance.map(|c| c.max(0.0)),
            cone,
            projected: number("owKind") == Some(1.0),
            projection,
        });
    }
    for node in document.nodes() {
        if let Some(look) = node.mesh().and_then(|mesh| look_of[mesh.index()]) {
            if scene.instances.len() >= MAX_INSTANCES {
                return Err(ModelError::Invalid(
                    "scène".into(),
                    "au plus 500 000 instances",
                ));
            }
            scene.instances.push((look, globals[node.index()]));
        }
    }
    if scene.instances.is_empty() {
        return Err(ModelError::Empty);
    }
    Ok(scene)
}

/// Texture de couleur (DDS embarqué) d'un matériau glTF, lue une fois par
/// image grâce à `cache`. `None` sans texture, ou si elle est illisible.
fn base_color_texture(
    material: &gltf::Material<'_>,
    blob: Option<&[u8]>,
    cache: &mut std::collections::HashMap<usize, Option<TextureData>>,
) -> Option<TextureData> {
    let image = material
        .pbr_metallic_roughness()
        .base_color_texture()?
        .texture()
        .source();
    cache
        .entry(image.index())
        .or_insert_with(|| embedded(&image, blob))
        .clone()
}

/// Texture DDS embarquée ; `None` : un autre format, ou illisible.
fn embedded(image: &gltf::Image<'_>, blob: Option<&[u8]>) -> Option<TextureData> {
    match image.source() {
        gltf::image::Source::View { view, mime_type } if mime_type == DDS_MIME => {
            TextureData::from_dds(view_bytes(&view, blob)?).ok()
        }
        _ => None,
    }
}

/// Octets d'une vue du tampon binaire.
fn view_bytes<'a>(view: &gltf::buffer::View<'_>, blob: Option<&'a [u8]>) -> Option<&'a [u8]> {
    let data = buffer_data(view.buffer(), blob)?;
    data.get(view.offset()..view.offset().checked_add(view.length())?)
}

/// Vérifie qu'il y a des triangles et calcule la boîte englobante.
fn finish(mut mesh: ModelMesh) -> Result<ModelMesh, ModelError> {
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

/// Ajoute une primitive à `mesh`, transformée par `node_matrix` ou, avec un
/// squelette, par le skinning en pose de référence.
#[expect(clippy::too_many_arguments, reason = "lecture d'une primitive glTF")]
fn push_primitive(
    mesh: &mut ModelMesh,
    primitive: &gltf::Primitive<'_>,
    blob: Option<&[u8]>,
    name: &str,
    skin_matrices: Option<&[Mat4]>,
    node_matrix: Mat4,
    color: Option<[f32; 3]>,
    uv_set: u32,
) -> Result<(), ModelError> {
    let name = name.to_owned();
    if primitive.mode() != gltf::mesh::Mode::Triangles {
        return Ok(());
    }
    let reader = primitive.reader(|buffer| buffer_data(buffer, blob));
    let Some(positions) = reader.read_positions() else {
        return Ok(());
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
    let color = match color {
        Some(color) => color,
        None if primitive.material().index().is_some() => [base[0], base[1], base[2]],
        None => DEFAULT_COLOR,
    };
    let uvs: Vec<[f32; 2]> = match reader
        .read_tex_coords(uv_set)
        .or_else(|| reader.read_tex_coords(0))
    {
        Some(uvs) => uvs.into_f32().collect(),
        None => vec![[0.0; 2]; count],
    };
    let uvs1: Vec<[f32; 2]> = match reader
        .read_tex_coords(1)
        .or_else(|| reader.read_tex_coords(0))
    {
        Some(uvs) => uvs.into_f32().collect(),
        None => vec![[0.0; 2]; count],
    };
    let weights: Vec<f32> = match reader.read_colors(0) {
        Some(colors) => colors.into_rgba_f32().map(|c| c[3]).collect(),
        None => vec![1.0; count],
    };
    if uvs.len() != count || uvs1.len() != count || weights.len() != count {
        return Err(ModelError::Invalid(
            name,
            "autant de coordonnées de texture et de couleurs que de positions",
        ));
    }

    // Matrice de chaque sommet : skinning en pose de référence ou nœud.
    let per_vertex: Option<Vec<Mat4>> = match skin_matrices {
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

    let tangents: Option<Vec<[f32; 4]>> = reader
        .read_tangents()
        .map(|t| t.collect())
        .filter(|t: &Vec<_>| t.len() == count);

    let first =
        u32::try_from(mesh.vertices.len()).map_err(|_| ModelError::TooLarge(MAX_VERTICES))?;
    for (i, (position, normal)) in positions.iter().zip(&normals).enumerate() {
        let matrix = per_vertex.as_ref().map_or(node_matrix, |m| m[i]);
        let p = matrix.transform_point3(Vec3::from(*position));
        let n = (normal_matrix(matrix) * Vec3::from(*normal)).normalize_or(Vec3::Y);
        if !p.is_finite() {
            return Err(ModelError::Invalid(name, "positions finies"));
        }
        // Une matrice en miroir retourne aussi la bitangente.
        let tangent = tangents.as_ref().map_or([0; 4], |tangents| {
            let [x, y, z, w] = tangents[i];
            let t = matrix
                .transform_vector3(Vec3::new(x, y, z))
                .normalize_or_zero();
            let side = if (w < 0.0) == (matrix.determinant() < 0.0) {
                1.0
            } else {
                -1.0
            };
            t.extend(side).to_array().map(|c| (c * 127.0).round() as i8)
        });
        mesh.vertices.push(Vertex {
            position: p.into(),
            normal: n.into(),
            color,
            uv: uvs[i],
            weight: weights[i],
            uv1: uvs1[i],
            tangent,
        });
    }

    let start = mesh.indices.len();
    match reader.read_indices() {
        Some(indices) => {
            for index in indices.into_u32() {
                if index as usize >= count {
                    return Err(ModelError::Invalid(name, "indices dans les bornes"));
                }
                mesh.indices.push(first + index);
            }
            if !(mesh.indices.len() - start).is_multiple_of(3) {
                return Err(ModelError::Invalid(name, "un multiple de 3 indices"));
            }
        }
        None => {
            let triangles = count - count % 3;
            mesh.indices.extend(first..first + triangles as u32);
        }
    }
    mesh.parts.push(MeshPart {
        first_index: start as u32,
        index_count: (mesh.indices.len() - start) as u32,
    });
    Ok(())
}

/// Un héros joue ses animations s'il a au moins l'arrêt et la course dans les
/// huit directions.
fn moves(armature: &Armature) -> bool {
    let has = |name: &str| armature.clips.contains_key(name);
    has("idle") && (0..8).all(|direction| has(&format!("run_{direction}")))
}

/// Os, animations et points d'attache. `nodes` : le nœud de chaque os.
fn armature(
    document: &gltf::Document,
    blob: Option<&[u8]>,
    globals: &[Mat4],
    nodes: &[usize],
    joints: &[Joint],
    segments: &[u8],
) -> Option<Armature> {
    use gltf::animation::util::ReadOutputs;
    let of_node: std::collections::HashMap<usize, usize> = nodes
        .iter()
        .enumerate()
        .map(|(joint, node)| (*node, joint))
        .collect();
    let mut clips = std::collections::BTreeMap::new();
    for animation in document.animations() {
        let mut tracks = vec![Tracks::default(); nodes.len()];
        for channel in animation.channels() {
            let Some(&joint) = of_node.get(&channel.target().node().index()) else {
                continue;
            };
            let reader = channel.reader(|buffer| buffer_data(buffer, blob));
            let (Some(times), Some(values)) = (reader.read_inputs(), reader.read_outputs()) else {
                continue;
            };
            let track = &mut tracks[joint];
            match values {
                ReadOutputs::Translations(v) => {
                    track.places = times.zip(v.map(Vec3::from)).collect();
                }
                ReadOutputs::Rotations(v) => {
                    track.turns = times.zip(v.into_f32().map(Quat::from_array)).collect();
                }
                ReadOutputs::Scales(v) => track.scales = times.zip(v.map(Vec3::from)).collect(),
                ReadOutputs::MorphTargetWeights(_) => {}
            }
        }
        clips.insert(animation.name().unwrap_or_default().to_owned(), tracks);
    }
    let mut points = Points::new();
    for (&node, &joint) in &of_node {
        let Some(node) = document.nodes().nth(node) else {
            continue;
        };
        for child in node.children() {
            if let Some(name) = child.name().filter(|name| name.starts_with(POINT)) {
                let place = Mat4::from_cols_array_2d(&child.transform().matrix());
                points.insert(name.to_owned(), (joint, place));
            }
        }
    }
    let document_nodes: Vec<_> = document.nodes().collect();
    let bones = joints
        .iter()
        .zip(nodes.iter().zip(segments))
        .map(|(joint, (&node, &segment))| {
            let own = Mat4::from_cols_array_2d(&document_nodes[node].transform().matrix());
            let (scale, turn, place) = own.to_scale_rotation_translation();
            Bone {
                parent: joint.parent,
                base: globals[node] * own.inverse(),
                rest: Local { place, turn, scale },
                segment,
            }
        })
        .collect();
    Armature::new(bones, clips, points)
}

/// Note dans chaque sommet ses segments et leurs poids ; `of_joint` : le
/// segment de chaque os de la peau.
fn bind(
    vertices: &mut [Vertex],
    primitive: &gltf::Primitive<'_>,
    blob: Option<&[u8]>,
    of_joint: &[u16],
) {
    let reader = primitive.reader(|buffer| buffer_data(buffer, blob));
    let joints = reader.read_joints(0).map(|j| j.into_u16().collect());
    let weights = reader.read_weights(0).map(|w| w.into_f32().collect());
    let joints: Vec<[u16; 4]> = joints.unwrap_or_default();
    let weights: Vec<[f32; 4]> = weights.unwrap_or_default();
    for (index, vertex) in vertices.iter_mut().enumerate() {
        let influences = joints.get(index).zip(weights.get(index));
        vertex.uv1 = rig::pack(influences.into_iter().flat_map(|(joints, weights)| {
            let segment = |joint: u16| of_joint.get(usize::from(joint)).copied().unwrap_or(0);
            joints
                .iter()
                .zip(weights)
                .map(move |(j, w)| (segment(*j), *w))
        }));
    }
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
    fn loads_a_map_as_shared_meshes_and_instances() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/test/maps/mini/map.glb"
        );
        let scene =
            load_glb_scene(&std::fs::read(path).expect("carte de test")).expect("carte lisible");
        assert_eq!(scene.meshes.len(), 1, "une géométrie partagée");
        assert_eq!(scene.looks.len(), 2, "deux habillages");
        assert_eq!(scene.instances.len(), 2);
        assert_eq!(scene.instances[0].1.w_axis.x, -2.0);
        assert_eq!(scene.instances[1].1.w_axis.x, 2.0);
        // Habillage rouge : une texture DDS ; l'autre : pas de matériau.
        assert_eq!(scene.textures.len(), 1);
        assert_eq!(scene.skipped_textures, 0);
        let red = scene.looks[scene.instances[0].0].materials[0].expect("matériau");
        assert_eq!(scene.materials[red].shader, Some(0x21));
        let texture = &scene.textures[scene.materials[red].base_color.expect("texture")];
        assert_eq!(texture.format, crate::texture::Format::Bc1Srgb);
        assert_eq!(scene.looks[scene.instances[1].0].materials, [None]);
        let mesh = &scene.meshes[0];
        assert_eq!(mesh.parts.len(), 1);
        assert!(mesh.vertices.iter().all(|v| v.color == [1.0; 3]));
        // Le quad de test (0..1 × 0..2 en X/Y) est vertical : pas de sol dessous.
        assert_eq!(scene.ground_below(-1.5, 0.0, 100.0), None);
    }

    #[test]
    fn single_model_loading_keeps_the_texture_of_each_part() {
        let bytes = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/test/maps/mini/map.glb"
        ))
        .unwrap();
        let (mesh, textures) = load_glb_textured(&bytes).unwrap();
        assert_eq!(mesh.parts.len(), 2, "une partie par nœud");
        assert_eq!(textures.len(), 2);
        assert!(textures[0].is_some() && textures[1].is_none());
    }

    #[test]
    fn finds_the_ground_under_a_point() {
        let floor = |y: f32| ModelMesh {
            rig: None,
            armature: None,
            screens: Vec::new(),
            vertices: [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]]
                .map(|[x, z]| Vertex {
                    position: [x, y, z],
                    normal: [0.0, 1.0, 0.0],
                    color: [1.0; 3],
                    uv: [0.0; 2],
                    weight: 1.0,
                    uv1: [0.0; 2],
                    tangent: [0; 4],
                })
                .to_vec(),
            indices: vec![0, 1, 2, 0, 2, 3],
            parts: vec![MeshPart {
                first_index: 0,
                index_count: 6,
            }],
            bounds: [[-1.0, y, -1.0], [1.0, y, 1.0]],
        };
        let at = |y: f32| (0, Mat4::from_translation(Vec3::new(0.0, y, 0.0)));
        // Trois planchers tournés vers le haut, à 3, 7 et 8 m.
        let scene = SceneModel {
            meshes: vec![floor(0.0)],
            looks: vec![Look {
                name: String::new(),
                mesh: 0,
                materials: vec![None],
            }],
            instances: vec![at(3.0), at(7.0), at(8.0)],
            ..SceneModel::default()
        };
        let near = |got: Option<f32>, want: f32| got.is_some_and(|y| (y - want).abs() < 1e-4);
        assert!(
            near(scene.ground_below(0.2, 0.3, 5.0), 3.0),
            "le sol, pas le plafond"
        );
        assert!(near(scene.ground_below(0.2, 0.3, 100.0), 8.0), "le toit");
        assert_eq!(scene.ground_below(5.0, 0.0, 100.0), None);
        assert_eq!(scene.vertex_count(), 12);
        // Sans plafond, le plus haut sol dégagé : 8 m (7 m n'a qu'1 m libre).
        assert!(near(scene.spawn_floor(0.2, 0.3, 2.0), 8.0));
        assert_eq!(scene.spawn_floor(5.0, 0.0, 2.0), None);

        // Un plafond (face vers le bas) à 6 m au-dessus du sol de 3 m : on
        // apparaît dedans, pas sur le toit à 8 m.
        let mut ceiling = floor(0.0);
        for vertex in &mut ceiling.vertices {
            vertex.normal = [0.0, -1.0, 0.0];
        }
        let mut indoor = scene.clone();
        indoor.meshes.push(ceiling);
        indoor.looks.push(Look {
            name: String::new(),
            mesh: 1,
            materials: vec![None],
        });
        indoor.instances = vec![at(-5.0), at(3.0), (1, at(6.0).1), at(8.0)];
        assert!(near(indoor.spawn_floor(0.2, 0.3, 2.0), 3.0));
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
