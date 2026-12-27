// SPDX-License-Identifier: MIT
//! Conversion d'un modèle `.owmdl` en glTF binaire (`.glb`).

use std::collections::BTreeMap;

use glam::{Mat4, Vec3};
use serde_json::{Value, json};

use crate::owanimclip::Clip;
use crate::owmdl::Model;

/// Influences d'os gardées par sommet (limite de Bevy et de la plupart des moteurs).
pub const MAX_JOINTS_PER_VERTEX: usize = 4;

/// Bilan de la conversion, pour le journal de l'outil.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Sommets qui avaient plus de 4 influences (réduites aux 4 plus fortes).
    pub vertices_with_dropped_influences: usize,
    /// Points d'attache lus mais pas encore exportés.
    pub hardpoints_skipped: usize,
    /// Maillages dont les couleurs de sommets ne sont pas encore exportées.
    pub meshes_with_colors_skipped: usize,
    pub materials: usize,
    /// Textures de couleur embarquées.
    pub textures: usize,
}

/// Tampon binaire du glTF, avec ses vues et accesseurs.
#[derive(Default)]
struct Builder {
    bin: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
}

impl Builder {
    fn view(&mut self, bytes: &[u8], target: Option<u32>) -> usize {
        while !self.bin.len().is_multiple_of(4) {
            self.bin.push(0);
        }
        let mut view =
            json!({ "buffer": 0, "byteOffset": self.bin.len(), "byteLength": bytes.len() });
        if let Some(target) = target {
            view["target"] = json!(target);
        }
        self.bin.extend_from_slice(bytes);
        self.views.push(view);
        self.views.len() - 1
    }

    fn accessor(
        &mut self,
        view: usize,
        component: u32,
        count: usize,
        kind: &str,
        extra: Value,
    ) -> usize {
        let mut accessor =
            json!({ "bufferView": view, "componentType": component, "count": count, "type": kind });
        if let (Some(a), Value::Object(e)) = (accessor.as_object_mut(), extra) {
            a.extend(e);
        }
        self.accessors.push(accessor);
        self.accessors.len() - 1
    }

    fn floats(
        &mut self,
        values: impl IntoIterator<Item = f32>,
        count: usize,
        kind: &str,
        extra: Value,
    ) -> usize {
        let bytes: Vec<u8> = values.into_iter().flat_map(f32::to_le_bytes).collect();
        let view = self.view(&bytes, Some(ARRAY_BUFFER));
        self.accessor(view, FLOAT, count, kind, extra)
    }

    /// Clés d'animation (vue sans usage de sommets).
    fn keys(
        &mut self,
        values: impl IntoIterator<Item = f32>,
        count: usize,
        kind: &str,
        extra: Value,
    ) -> usize {
        let bytes: Vec<u8> = values.into_iter().flat_map(f32::to_le_bytes).collect();
        let view = self.view(&bytes, None);
        self.accessor(view, FLOAT, count, kind, extra)
    }
}

const ARRAY_BUFFER: u32 = 34962;
const ELEMENT_ARRAY_BUFFER: u32 = 34963;
const FLOAT: u32 = 5126;
const UNSIGNED_SHORT: u32 = 5123;
const UNSIGNED_INT: u32 = 5125;

/// Convertit le modèle en `.glb` autonome.
pub fn to_glb(model: &Model) -> (Vec<u8>, Report) {
    to_glb_with(
        model,
        &MapAssets::default(),
        &std::collections::HashMap::new(),
        &[],
    )
}

/// Comme [`to_glb`], avec les matériaux lus de son model look (`look` :
/// identifiant de matériau → chemin du matériau dans `assets`) : les parties
/// reçoivent leur vrai matériau et leur texture de couleur embarquée.
pub fn to_glb_with(
    model: &Model,
    assets: &MapAssets,
    look: &std::collections::HashMap<u64, String>,
    clips: &[(String, Clip)],
) -> (Vec<u8>, Report) {
    let mut b = Builder::default();
    let mut report = Report::default();
    let has_skin = !model.bones.is_empty();

    // Matériaux provisoires, un par identifiant, dans un ordre stable.
    let material_ids: BTreeMap<u64, usize> = model
        .meshes
        .iter()
        .map(|mesh| mesh.material)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .enumerate()
        .map(|(index, id)| (id, index))
        .collect();
    // Matériaux lus du model look d'abord, puis un provisoire par
    // identifiant restant.
    let mut writer = MaterialWriter::default();
    let mut slot: BTreeMap<u64, usize> = BTreeMap::new();
    for id in material_ids.keys() {
        if let Some(material) = look.get(id).and_then(|p| writer.get(&mut b, assets, p)) {
            slot.insert(*id, material);
        }
    }
    for id in material_ids.keys() {
        if !slot.contains_key(id) {
            writer.materials.push(json!({ "name": format!("material_{id:016X}"), "pbrMetallicRoughness": { "metallicFactor": 0.0 } }));
            slot.insert(*id, writer.materials.len() - 1);
        }
    }
    report.materials = writer.materials.len();
    report.textures = writer.images.len();

    let primitives: Vec<Value> = geometry(&mut b, model, has_skin, &mut report)
        .into_iter()
        .map(|part| part.primitive(Some(slot[&part.material])))
        .collect();

    // Nœuds : 0 = racine, 1 = maillage, puis un nœud par os.
    let bone_node = |index: usize| index + 2;
    let mut nodes = vec![
        json!({ "name": "root", "children": [1] }),
        json!({ "name": if model.name.is_empty() { "model" } else { model.name.as_str() }, "mesh": 0 }),
    ];
    let mut root_children = vec![json!(1)];
    if has_skin {
        nodes[1]["skin"] = json!(0);
        for (index, bone) in model.bones.iter().enumerate() {
            let children: Vec<usize> = model
                .bones
                .iter()
                .enumerate()
                .filter(|(_, b)| b.parent == Some(index))
                .map(|(child, _)| bone_node(child))
                .collect();
            let mut node = json!({
                "name": bone.name,
                "translation": bone.translation.to_array(),
                "rotation": bone.rotation.normalize().to_array(),
                "scale": bone.scale.to_array(),
            });
            if !children.is_empty() {
                node["children"] = json!(children);
            }
            nodes.push(node);
            if bone.parent.is_none() {
                root_children.push(json!(bone_node(index)));
            }
        }
        // Points d'attache : des nœuds portés par leur os.
        let world = bone_world_matrices(model);
        for point in &model.hardpoints {
            let Some(bone) = model.bones.iter().position(|b| b.name == point.bone) else {
                report.hardpoints_skipped += 1;
                continue;
            };
            let place = Mat4::from_rotation_translation(point.rotation.normalize(), point.position);
            let (_, turn, at) = (world[bone].inverse() * place).to_scale_rotation_translation();
            let index = nodes.len();
            nodes.push(json!({
                "name": point.name,
                "translation": at.to_array(),
                "rotation": turn.normalize().to_array(),
            }));
            let holder = &mut nodes[bone_node(bone)];
            match holder.get_mut("children").and_then(Value::as_array_mut) {
                Some(children) => children.push(json!(index)),
                None => holder["children"] = json!([index]),
            }
        }
        nodes[0]["children"] = json!(root_children);
    }

    let mut skins = Vec::new();
    if has_skin {
        let world = bone_world_matrices(model);
        let inverse: Vec<f32> = world
            .iter()
            .flat_map(|m| m.inverse().to_cols_array())
            .collect();
        let accessor = b.floats(inverse, model.bones.len(), "MAT4", json!({}));
        let joints: Vec<usize> = (0..model.bones.len()).map(bone_node).collect();
        skins.push(json!({ "inverseBindMatrices": accessor, "joints": joints, "skeleton": 0 }));
    }

    let animations: Vec<Value> = clips
        .iter()
        .map(|(name, clip)| animation(&mut b, model, name, clip, bone_node))
        .collect();

    let mut document = json!({
        "asset": { "version": "2.0", "generator": format!("promethee-import {}", env!("CARGO_PKG_VERSION")) },
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": nodes,
        "meshes": [{ "name": model.name, "primitives": primitives }],
        "accessors": b.accessors,
        "bufferViews": b.views,
        "buffers": [{ "byteLength": b.bin.len() }],
    });
    if !skins.is_empty() {
        document["skins"] = json!(skins);
    }
    if !animations.is_empty() {
        document["animations"] = json!(animations);
    }
    writer.finish(&mut document);
    (glb(&document, b.bin), report)
}

/// Une animation : une piste par os connu du modèle et par grandeur. Les
/// valeurs relatives au parent sont celles du jeu, comme les nœuds.
fn animation(
    b: &mut Builder,
    model: &Model,
    name: &str,
    clip: &Clip,
    bone_node: impl Fn(usize) -> usize,
) -> Value {
    let (mut channels, mut samplers) = (Vec::new(), Vec::new());
    let mut track =
        |b: &mut Builder, node: usize, path: &str, frames: Vec<u32>, values: Vec<f32>| {
            let Some((first, last)) = frames.first().zip(frames.last()) else {
                return;
            };
            let time = |frame: u32| frame as f32 / clip.fps;
            let limits = json!({ "min": [time(*first)], "max": [time(*last)] });
            let count = frames.len();
            let kind = if path == "rotation" { "VEC4" } else { "VEC3" };
            let input = b.keys(frames.into_iter().map(time), count, "SCALAR", limits);
            let output = b.keys(values, count, kind, json!({}));
            channels.push(json!({
                "sampler": samplers.len(),
                "target": { "node": node, "path": path },
            }));
            samplers.push(json!({ "input": input, "output": output, "interpolation": "LINEAR" }));
        };
    for tracks in &clip.bones {
        let Some(bone) = model.bones.iter().position(|bone| bone.name == tracks.name) else {
            continue; // os d'un autre modèle (arme…)
        };
        let node = bone_node(bone);
        for (path, keys) in [
            ("translation", &tracks.positions),
            ("scale", &tracks.scales),
        ] {
            let values = keys.iter().flat_map(|(_, v)| v.to_array()).collect();
            track(
                b,
                node,
                path,
                keys.iter().map(|(at, _)| *at).collect(),
                values,
            );
        }
        let keys = &tracks.rotations;
        let values = keys.iter().flat_map(|(_, q)| q.to_array()).collect();
        track(
            b,
            node,
            "rotation",
            keys.iter().map(|(at, _)| *at).collect(),
            values,
        );
    }
    json!({ "name": name, "channels": channels, "samplers": samplers })
}

/// Géométrie d'un maillage DataTool déjà écrite dans le tampon : ses
/// accesseurs peuvent servir à plusieurs primitives (un même modèle habillé
/// de plusieurs matériaux).
struct Part {
    attributes: serde_json::Map<String, Value>,
    indices: usize,
    /// Identifiant de matériau du `.owmdl`.
    material: u64,
    /// Rang du sous-maillage dans le `.owmdl`.
    index: usize,
}

impl Part {
    fn primitive(&self, material: Option<usize>) -> Value {
        let mut primitive = json!({ "attributes": self.attributes, "indices": self.indices });
        if let Some(material) = material {
            primitive["material"] = json!(material);
        }
        primitive
    }
}

/// Écrit les maillages de `model` (avec influences si `with_skin`).
fn geometry(b: &mut Builder, model: &Model, with_skin: bool, report: &mut Report) -> Vec<Part> {
    let has_skin = with_skin;
    let mut primitives = Vec::new();
    for (index, mesh) in model.meshes.iter().enumerate() {
        if mesh.positions.is_empty() || mesh.triangles.is_empty() {
            continue;
        }
        let count = mesh.positions.len();
        let (min, max) = mesh.positions.iter().fold(
            (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
            |(min, max), p| (min.min(*p), max.max(*p)),
        );
        let mut attributes = serde_json::Map::new();
        attributes.insert(
            "POSITION".into(),
            json!(b.floats(
                mesh.positions.iter().flat_map(|p| p.to_array()),
                count,
                "VEC3",
                json!({ "min": min.to_array(), "max": max.to_array() })
            )),
        );
        attributes.insert(
            "NORMAL".into(),
            json!(
                b.floats(
                    mesh.normals
                        .iter()
                        .flat_map(|n| n.normalize_or(Vec3::Y).to_array()),
                    count,
                    "VEC3",
                    json!({})
                )
            ),
        );
        attributes.insert(
            "TANGENT".into(),
            json!(b.floats(
                mesh.tangents.iter().flat_map(|t| {
                    let xyz = t.truncate().normalize_or(Vec3::X);
                    [xyz.x, xyz.y, xyz.z, if t.w < 0.0 { -1.0 } else { 1.0 }]
                }),
                count,
                "VEC4",
                json!({})
            )),
        );
        for (set, uvs) in mesh.uvs.iter().take(2).enumerate() {
            attributes.insert(
                format!("TEXCOORD_{set}"),
                json!(b.floats(
                    uvs.iter().flat_map(|uv| uv.to_array()),
                    count,
                    "VEC2",
                    json!({})
                )),
            );
        }
        if has_skin {
            let mut joints = Vec::with_capacity(count * 4);
            let mut weights = Vec::with_capacity(count * 4);
            for list in &mesh.influences {
                let mut sorted = list.clone();
                sorted.sort_by(|a, b| b.1.total_cmp(&a.1));
                if sorted.len() > MAX_JOINTS_PER_VERTEX {
                    report.vertices_with_dropped_influences += 1;
                    sorted.truncate(MAX_JOINTS_PER_VERTEX);
                }
                let total: f32 = sorted.iter().map(|(_, w)| w).sum();
                for k in 0..MAX_JOINTS_PER_VERTEX {
                    match sorted.get(k) {
                        Some((joint, weight)) if total > 0.0 => {
                            joints.push(*joint);
                            weights.push(weight / total);
                        }
                        // Sommet sans influence : rattaché entièrement à l'os 0.
                        _ if k == 0 && total <= 0.0 => {
                            joints.push(0);
                            weights.push(1.0);
                        }
                        _ => {
                            joints.push(0);
                            weights.push(0.0);
                        }
                    }
                }
            }
            let joint_bytes: Vec<u8> = joints.iter().flat_map(|j| j.to_le_bytes()).collect();
            let view = b.view(&joint_bytes, Some(ARRAY_BUFFER));
            attributes.insert(
                "JOINTS_0".into(),
                json!(b.accessor(view, UNSIGNED_SHORT, count, "VEC4", json!({}))),
            );
            attributes.insert(
                "WEIGHTS_0".into(),
                json!(b.floats(weights, count, "VEC4", json!({}))),
            );
        }
        // Couleur de sommets n° 1 (RGBA) : dans les cartes, son alpha sert
        // de poids aux couches posées sur d'autres (terrain, marquages).
        // La seconde série n'est pas exportée.
        if mesh.colors[0].len() == count {
            attributes.insert(
                "COLOR_0".into(),
                json!(
                    b.floats(
                        mesh.colors[0]
                            .iter()
                            .flat_map(|c| c.clamp(glam::Vec4::ZERO, glam::Vec4::ONE).to_array()),
                        count,
                        "VEC4",
                        json!({})
                    )
                ),
            );
        }
        if mesh.colors[1].iter().any(|c| *c != glam::Vec4::ZERO) {
            report.meshes_with_colors_skipped += 1;
        }
        let index_bytes: Vec<u8> = mesh
            .triangles
            .iter()
            .flatten()
            .flat_map(|i| i.to_le_bytes())
            .collect();
        let view = b.view(&index_bytes, Some(ELEMENT_ARRAY_BUFFER));
        let indices = b.accessor(
            view,
            UNSIGNED_INT,
            mesh.triangles.len() * 3,
            "SCALAR",
            json!({}),
        );
        primitives.push(Part {
            attributes,
            indices,
            material: mesh.material,
            index,
        });
    }

    primitives
}

/// Matrices monde de la pose de référence, os par os.
fn bone_world_matrices(model: &Model) -> Vec<Mat4> {
    let mut world: Vec<Option<Mat4>> = vec![None; model.bones.len()];
    fn resolve(model: &Model, index: usize, world: &mut Vec<Option<Mat4>>, depth: usize) -> Mat4 {
        if let Some(matrix) = world[index] {
            return matrix;
        }
        let bone = &model.bones[index];
        let local = Mat4::from_scale_rotation_translation(
            bone.scale,
            bone.rotation.normalize(),
            bone.translation,
        );
        let matrix = match bone.parent {
            // Une hiérarchie en boucle est coupée au lieu de déborder la pile.
            Some(parent) if depth < model.bones.len() => {
                resolve(model, parent, world, depth + 1) * local
            }
            _ => local,
        };
        world[index] = Some(matrix);
        matrix
    }
    (0..model.bones.len())
        .map(|index| resolve(model, index, &mut world, 0))
        .collect()
}

/// Assemble un `.glb` : en-tête, morceau JSON, morceau binaire.
fn glb(document: &Value, mut bin: Vec<u8>) -> Vec<u8> {
    let mut json = serde_json::to_vec(document).expect("JSON sérialisable");
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let total = 12 + 8 + json.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&json);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(&bin);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owmdl::{read, tests::sample_file};
    use glam::Quat;

    /// Les pistes des os connus deviennent des canaux glTF ; un os inconnu du
    /// modèle est ignoré.
    #[test]
    fn clips_become_gltf_animations() {
        use crate::owanimclip::BoneTracks;
        let model = read(&sample_file()).unwrap();
        let name = model.bones[1].name.clone();
        let clip = Clip {
            fps: 30.0,
            frames: 16,
            bones: vec![
                BoneTracks {
                    name,
                    positions: vec![(0, Vec3::X), (15, Vec3::Y)],
                    rotations: vec![(0, glam::Quat::IDENTITY)],
                    ..BoneTracks::default()
                },
                BoneTracks {
                    name: "bone_FFFF".into(),
                    positions: vec![(0, Vec3::X)],
                    ..BoneTracks::default()
                },
            ],
        };
        let clips = [("run_0".to_owned(), clip)];
        let (glb, _) = to_glb_with(&model, &MapAssets::default(), &Default::default(), &clips);
        let gltf = gltf::Gltf::from_slice(&glb).expect("glTF valide");
        let animation = gltf.animations().next().expect("animation");
        assert_eq!(animation.name(), Some("run_0"));
        assert_eq!(animation.channels().count(), 2);
        let channel = animation.channels().next().unwrap();
        assert_eq!(channel.target().node().name(), Some(&*model.bones[1].name));
        let times: Vec<f32> = channel
            .reader(|_| gltf.blob.as_deref())
            .read_inputs()
            .unwrap()
            .collect();
        assert_eq!(times, [0.0, 0.5]);
    }

    #[test]
    fn converted_model_is_valid_gltf_with_skin_and_uvs() {
        let model = read(&sample_file()).unwrap();
        let (glb, report) = to_glb(&model);
        assert_eq!(report.materials, 1);
        assert_eq!(report.vertices_with_dropped_influences, 0);

        let gltf = gltf::Gltf::from_slice(&glb).expect("glTF valide");
        let blob = gltf.blob.as_deref().expect("morceau binaire");
        let mesh = gltf.meshes().next().unwrap();
        let primitive = mesh.primitives().next().unwrap();
        let reader = primitive.reader(|_| Some(blob));
        let positions: Vec<[f32; 3]> = reader.read_positions().unwrap().collect();
        assert_eq!(positions[2], [1.0, 2.0, 0.0]);
        let uvs: Vec<[f32; 2]> = reader.read_tex_coords(0).unwrap().into_f32().collect();
        assert_eq!(uvs[0], [0.0, 1.0]);
        let joints: Vec<[u16; 4]> = reader.read_joints(0).unwrap().into_u16().collect();
        let weights: Vec<[f32; 4]> = reader.read_weights(0).unwrap().into_f32().collect();
        assert_eq!(joints[2], [1, 0, 0, 0]);
        assert_eq!(weights[2], [0.75, 0.25, 0.0, 0.0]);
        let indices: Vec<u32> = reader.read_indices().unwrap().into_u32().collect();
        assert_eq!(indices, [0, 1, 2, 0, 2, 3]);

        let skin = gltf.skins().next().expect("squelette");
        assert_eq!(skin.joints().count(), 2);
        let inverse: Vec<[[f32; 4]; 4]> = skin
            .reader(|_| Some(blob))
            .read_inverse_bind_matrices()
            .unwrap()
            .collect();
        // L'enfant est à (0, 1, 0), tourné de 0,5 rad autour de Z : sa
        // matrice de liaison inverse annule exactement cette pose.
        let child = Mat4::from_rotation_translation(Quat::from_rotation_z(0.5), Vec3::Y);
        let product = Mat4::from_cols_array_2d(&inverse[1]) * child;
        assert!(product.abs_diff_eq(Mat4::IDENTITY, 1e-5), "{product:?}");

        // Le paquet passe la validation de promethee-pack.
        promethee_pack::inspect_glb(&glb).expect("accepté par promethee-pack");
    }

    #[test]
    fn more_than_four_influences_keep_the_strongest() {
        let mut mesh = crate::owmdl::tests::sample_mesh();
        mesh.influences[0] = vec![(0, 0.1), (1, 0.4), (0, 0.05), (1, 0.2), (0, 0.25)];
        let file = crate::owmdl::write::model(
            &[
                ("bone_0001", -1, Vec3::ZERO, Vec3::ZERO),
                ("bone_0002", 0, Vec3::Y, Vec3::ZERO),
            ],
            &[mesh],
        );
        let model = read(&file).unwrap();
        let (glb, report) = to_glb(&model);
        assert_eq!(report.vertices_with_dropped_influences, 1);
        let gltf = gltf::Gltf::from_slice(&glb).unwrap();
        let blob = gltf.blob.as_deref().unwrap();
        let primitive = gltf.meshes().next().unwrap().primitives().next().unwrap();
        let weights: Vec<[f32; 4]> = primitive
            .reader(|_| Some(blob))
            .read_weights(0)
            .unwrap()
            .into_f32()
            .collect();
        let sum: f32 = weights[0].iter().sum();
        assert!((sum - 1.0).abs() < 1e-6);
        assert!((weights[0][0] - 0.4 / 0.95).abs() < 1e-6);
    }
}

/// Bilan de la conversion d'une carte.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MapReport {
    pub models: usize,
    pub placements: usize,
    /// Placements dont le modèle manquait ou était illisible.
    pub missing: usize,
    /// Matériaux glTF (lus, avec ou sans texture de couleur).
    pub materials: usize,
    /// Textures embarquées.
    pub textures: usize,
    /// Parties de modèle sans texture de couleur (matériau absent, sans
    /// rôle de couleur, ou texture illisible) : couleur unie.
    pub untextured_parts: usize,
    /// Lumières écrites (extension `KHR_lights_punctual`).
    pub lights: usize,
    /// Lumières avec une texture de projection embarquée.
    pub projected_lights: usize,
    /// Matériaux avec une texture d'occlusion ambiante.
    pub occluded_materials: usize,
    /// Matériaux avec une texture de normales.
    pub relief_materials: usize,
    /// Matériaux avec une texture de surface (métal et brillance).
    pub shiny_materials: usize,
}

/// Ce qu'une carte référence, lu depuis l'export. Les chemins sont relatifs
/// au dossier du `.owmap`, avec des `/`, normalisés.
#[derive(Default)]
pub struct MapAssets {
    /// `.owmdl` lus, par chemin.
    pub models: std::collections::HashMap<String, Model>,
    /// Model looks : identifiant de matériau → chemin du matériau.
    pub looks: std::collections::HashMap<String, std::collections::HashMap<u64, String>>,
    /// Matériaux lus → index de leur shader.
    pub shaders: std::collections::HashMap<String, u32>,
    /// Matériau → chemin de son masque d'opacité (décalques).
    /// Matériau → masque d'opacité : chemin et canal de l'opacité (0 = R).
    pub opacity: std::collections::HashMap<String, (String, u8)>,
    /// Matériau → chemin de sa seconde couche de couleur (mêlée par l'alpha
    /// des couleurs de sommet).
    pub layers: std::collections::HashMap<String, String>,
    /// Matériau → opacité d'une surface translucide (vitre).
    pub translucent: std::collections::HashMap<String, f32>,
    /// Matériaux en mélange additif (hologrammes).
    pub additive: std::collections::HashSet<String>,
    /// Matériau d'un écran d'arme → son nom.
    pub screens: std::collections::HashMap<String, String>,
    /// Matériau → teinte lue dans sa rampe de couleur (peut dépasser 1).
    pub tints: std::collections::HashMap<String, [f32; 3]>,
    /// Matériau → règles de collision d'un volume invisible
    /// (`promethee_sim::collision::flags`).
    pub volumes: std::collections::HashMap<String, u8>,
    /// Matériau → chemin de sa texture de couleur, s'il en a une lisible.
    pub base_colors: std::collections::HashMap<String, String>,
    /// Modèle → sous-parties (rang dans le `.owmdl`) qui sont des volumes de
    /// collision, avec leurs règles : invisibles, quel que soit le matériau.
    pub part_volumes: std::collections::HashMap<String, std::collections::HashMap<usize, u8>>,
    /// Matériau → chemin de sa texture d'occlusion ambiante (BC4) et jeu d'UV à lire.
    pub occlusion: std::collections::HashMap<String, (String, u32)>,
    /// Matériau → chemin de sa texture de normales (BC5).
    pub normals: std::collections::HashMap<String, String>,
    /// Matériau → chemin de sa texture de surface (BC1 linéaire).
    pub surfaces: std::collections::HashMap<String, String>,
    /// GUID d'une texture de projection de lumière → chemin de la texture.
    pub projections: std::collections::HashMap<u64, String>,
    /// Textures DDS, par chemin (vérifiées).
    pub textures: std::collections::HashMap<String, Vec<u8>>,
}

/// Matériaux glTF d'un fichier, créés à la demande depuis les matériaux
/// lus (un par chemin), avec leurs textures de couleur embarquées en DDS.
#[derive(Default)]
struct MaterialWriter<'a> {
    of: std::collections::HashMap<&'a str, usize>,
    texture_of: std::collections::HashMap<&'a str, usize>,
    materials: Vec<Value>,
    /// Matériaux de volume sans texture, par règles.
    volume_of: std::collections::HashMap<u8, usize>,
    textures: Vec<Value>,
    images: Vec<Value>,
}

impl<'a> MaterialWriter<'a> {
    /// Matériau glTF du matériau lu `path`, ou `None` s'il n'a pas été lu.
    fn get(&mut self, b: &mut Builder, assets: &'a MapAssets, path: &str) -> Option<usize> {
        let (path, shader) = assets.shaders.get_key_value(path)?;
        if let Some(index) = self.of.get(path.as_str()) {
            return Some(*index);
        }
        let texture = assets
            .base_colors
            .get(path)
            .and_then(|texture| self.embed(b, assets, texture));
        let mask = texture.and_then(|_| {
            assets
                .opacity
                .get(path)
                .and_then(|(mask, channel)| Some((self.embed(b, assets, mask)?, *channel)))
        });
        let layer = texture.and_then(|_| {
            assets
                .layers
                .get(path)
                .and_then(|layer| self.embed(b, assets, layer))
        });
        let mut pbr = json!({ "metallicFactor": 0.0 });
        if let Some(texture) = texture {
            pbr["baseColorTexture"] = json!({ "index": texture });
        }
        let mut material = json!({
            "name": path,
            "pbrMetallicRoughness": pbr,
            "extras": { "owShader": shader },
        });
        if let Some(rules) = assets.volumes.get(path) {
            // Volume de collision : invisible en jeu, règles pour la collision.
            material["extras"]["owVolume"] = json!(rules);
        }
        if let Some(name) = assets.screens.get(path) {
            // Écran : le client lui met la texture qui correspond à son état.
            material["extras"]["owScreen"] = json!(name);
        }
        if assets.additive.contains(path) {
            // Mélange additif : pas d'équivalent glTF, noté en extras.
            material["alphaMode"] = json!("BLEND");
            material["extras"]["owBlend"] = json!("additive");
        }
        if let Some(opacity) = assets.translucent.get(path) {
            // Vitre : mélangée avec ce qu'il y a derrière (glTF standard).
            material["alphaMode"] = json!("BLEND");
            material["pbrMetallicRoughness"]["baseColorFactor"] = json!([1.0, 1.0, 1.0, opacity]);
        }
        if let Some(tint) = assets.tints.get(path) {
            // Teinte HDR (au-delà de 1) : pas de baseColorFactor, en extras.
            material["extras"]["owTint"] = json!(tint);
        }
        if texture.is_some()
            && let Some((path, uv_set)) = assets.occlusion.get(path)
            && let Some(occlusion) = self.embed(b, assets, path)
        {
            // Occlusion ambiante (glTF standard : canal rouge, ici le seul).
            // Un maillage sans second jeu d'UV lit le premier (repli du
            // chargeur de Prométhée).
            material["occlusionTexture"] = json!({ "index": occlusion, "texCoord": uv_set });
        }
        if texture.is_some()
            && let Some(path) = assets.normals.get(path)
            && let Some(normals) = self.embed(b, assets, path)
        {
            // BC5 : X et Y seulement, le lecteur reconstruit Z.
            material["normalTexture"] = json!({ "index": normals });
        }
        if texture.is_some()
            && let Some(path) = assets.surfaces.get(path)
            && let Some(surface) = self.embed(b, assets, path)
        {
            // Disposition du jeu, différente de `metallicRoughnessTexture`.
            material["extras"]["owSurfaceTexture"] = json!(surface);
        }
        if let Some(layer) = layer {
            // Seconde couche : là où l'alpha des sommets tend vers 0.
            material["extras"]["owLayerTexture"] = json!(layer);
        }
        if let Some((mask, channel)) = mask {
            // Alpha d'un masque à part (pas celui de la texture de couleur) :
            // noté en extras, lu par le chargeur de Prométhée.
            material["alphaMode"] = json!("MASK");
            material["extras"]["owOpacityTexture"] = json!(mask);
            if channel != 0 {
                material["extras"]["owOpacityChannel"] = json!(channel);
            }
        }
        self.materials.push(material);
        self.of.insert(path.as_str(), self.materials.len() - 1);
        Some(self.materials.len() - 1)
    }

    /// Texture glTF de la DDS `path` (embarquée une seule fois).
    fn embed(&mut self, b: &mut Builder, assets: &'a MapAssets, path: &str) -> Option<usize> {
        let (path, bytes) = assets.textures.get_key_value(path)?;
        Some(*self.texture_of.entry(path.as_str()).or_insert_with(|| {
            let view = b.view(bytes, None);
            self.images.push(json!({ "bufferView": view, "mimeType": client_assets::texture::DDS_MIME, "name": path }));
            let image = self.images.len() - 1;
            self.textures.push(json!({
                "source": image,
                "extensions": { "MSFT_texture_dds": { "source": image } },
            }));
            self.textures.len() - 1
        }))
    }

    fn is_textured(&self, material: usize) -> bool {
        self.materials[material]["pbrMetallicRoughness"]["baseColorTexture"].is_object()
    }

    /// Matériau d'une sous-partie volume de collision : invisible en jeu.
    fn volume(&mut self, rules: u8) -> usize {
        *self.volume_of.entry(rules).or_insert_with(|| {
            self.materials.push(json!({
                "name": format!("volume de collision {rules:#04x}"),
                "pbrMetallicRoughness": { "metallicFactor": 0.0 },
                "extras": { "owVolume": rules },
            }));
            self.materials.len() - 1
        })
    }

    /// Ajoute matériaux, textures et images au document.
    fn finish(self, document: &mut Value) {
        if !self.textures.is_empty() {
            document["textures"] = json!(self.textures);
            document["images"] = json!(self.images);
            document["extensionsUsed"] = json!(["MSFT_texture_dds"]);
        }
        if !self.materials.is_empty() {
            document["materials"] = json!(self.materials);
        }
    }
}

/// Convertit une carte en `.glb` : un maillage glTF par couple (modèle, model
/// look), qui partagent la géométrie du modèle ; un nœud par placement
/// (instances). Les textures de couleur sont embarquées en DDS (extension
/// `MSFT_texture_dds`).
pub fn map_to_glb(map: &crate::owmap::Map, assets: &MapAssets) -> (Vec<u8>, MapReport) {
    use std::collections::HashMap;
    let mut b = Builder::default();
    let mut report = MapReport::default();
    let mut ignored = Report::default();

    let mut geometries: HashMap<&str, Option<Vec<Part>>> = HashMap::new();
    let mut mesh_of: HashMap<(&str, &str), usize> = HashMap::new();
    let mut writer = MaterialWriter::default();
    let (mut meshes, mut nodes) = (Vec::new(), Vec::new());

    for placement in &map.placements {
        let parts = geometries
            .entry(placement.model.as_str())
            .or_insert_with(|| {
                let model = assets.models.get(&placement.model)?;
                let parts = geometry(&mut b, model, false, &mut ignored);
                (!parts.is_empty()).then_some(parts)
            });
        let Some(parts) = parts else {
            report.missing += 1;
            continue;
        };
        let key = (placement.model.as_str(), placement.material.as_str());
        let mesh = match mesh_of.get(&key) {
            Some(mesh) => *mesh,
            None => {
                let look = assets.looks.get(&placement.material);
                let mut primitives = Vec::new();
                let volumes = assets.part_volumes.get(&placement.model);
                for part in parts.iter() {
                    if let Some(rules) = volumes.and_then(|v| v.get(&part.index)) {
                        let volume = writer.volume(*rules);
                        primitives.push(part.primitive(Some(volume)));
                        continue;
                    }
                    let material = look
                        .and_then(|look| look.get(&part.material))
                        .and_then(|path| writer.get(&mut b, assets, path));
                    let textured = material.is_some_and(|m| writer.is_textured(m));
                    if !textured {
                        report.untextured_parts += 1;
                    }
                    primitives.push(part.primitive(material));
                }
                meshes.push(json!({ "name": placement.model, "primitives": primitives }));
                mesh_of.insert(key, meshes.len() - 1);
                meshes.len() - 1
            }
        };
        nodes.push(json!({
            "mesh": mesh,
            "translation": placement.translation.to_array(),
            "rotation": placement.rotation.normalize().to_array(),
            "scale": placement.scale.to_array(),
        }));
    }
    report.models = geometries.values().filter(|g| g.is_some()).count();
    report.placements = nodes.len();

    // Lumières : extension standard `KHR_lights_punctual`, avec les valeurs
    // du jeu telles quelles en extras (unités inconnues, couleur au-delà
    // de 1). Le sens d'une lumière à cône n'est pas connu non plus : la
    // rotation du jeu est gardée, et glTF la fait éclairer vers -Z local.
    let mut lights = Vec::new();
    for light in &map.lights {
        use crate::owmap::LightKind;
        let projection = light
            .projections
            .iter()
            .find(|guid| **guid != 0)
            .and_then(|guid| assets.projections.get(guid))
            .and_then(|path| writer.embed(&mut b, assets, path));
        let brightest = light.color.max_element();
        let normalized = if brightest > 0.0 {
            light.color / brightest
        } else {
            glam::Vec3::ZERO
        };
        let kind = match light.kind {
            LightKind::Point => 0,
            LightKind::Frustum => 1,
            LightKind::Other(other) => other,
        };
        let mut entry = json!({
            "type": "point",
            "color": normalized.to_array(),
            "intensity": (light.intensity * brightest).max(0.0),
            "extras": {
                "owKind": kind,
                "owFov": light.fov,
                "owColor": light.color.to_array(),
                "owIntensity": light.intensity,
            },
        });
        if light.kind == LightKind::Frustum && light.fov > 0.0 {
            entry["type"] = json!("spot");
            entry["spot"] = json!({
                "innerConeAngle": 0.0,
                "outerConeAngle": (light.fov * 0.5).to_radians().clamp(1e-3, std::f32::consts::FRAC_PI_2),
            });
        }
        if let Some(texture) = projection {
            entry["extras"]["owProjection"] = json!(texture);
            report.projected_lights += 1;
        }
        lights.push(entry);
        nodes.push(json!({
            "name": format!("lumière {}", lights.len() - 1),
            "translation": light.translation.to_array(),
            "rotation": light.rotation.normalize().to_array(),
            "extensions": { "KHR_lights_punctual": { "light": lights.len() - 1 } },
        }));
    }
    report.lights = lights.len();
    report.materials = writer.materials.len();
    report.occluded_materials = writer
        .materials
        .iter()
        .filter(|m| m["occlusionTexture"].is_object())
        .count();
    report.relief_materials = writer
        .materials
        .iter()
        .filter(|m| m["normalTexture"].is_object())
        .count();
    report.shiny_materials = writer
        .materials
        .iter()
        .filter(|m| m["extras"]["owSurfaceTexture"].is_number())
        .count();
    report.textures = writer.images.len();

    let roots: Vec<usize> = (0..nodes.len()).collect();
    let mut document = json!({
        "asset": { "version": "2.0", "generator": format!("promethee-import {}", env!("CARGO_PKG_VERSION")) },
        "scene": 0,
        "scenes": [{ "name": map.name, "nodes": roots }],
        "nodes": nodes,
        "meshes": meshes,
        "accessors": b.accessors,
        "bufferViews": b.views,
        "buffers": [{ "byteLength": b.bin.len() }],
    });
    writer.finish(&mut document);
    if !lights.is_empty() {
        document["extensions"] = json!({ "KHR_lights_punctual": { "lights": lights } });
        let mut used = document["extensionsUsed"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        used.push(json!("KHR_lights_punctual"));
        document["extensionsUsed"] = json!(used);
    }
    (glb(&document, b.bin), report)
}

#[cfg(test)]
mod map_tests {
    use super::*;
    use crate::owmdl::{read, tests::sample_file};
    use glam::Quat;

    /// Petite carte : un modèle posé deux fois, avec deux habillages (l'un
    /// texturé en rouge, l'autre sans matériau), et un modèle absent.
    pub(crate) fn mini_map() -> (crate::owmap::Map, MapAssets) {
        use crate::owmap::{Map, Placement};
        use client_assets::texture::{Format, testing::solid_dds};
        use glam::Vec3;
        let place = |model: &str, look: &str, x: f32, yaw: f32| Placement {
            model: model.into(),
            material: look.into(),
            translation: Vec3::new(x, 0.0, 0.0),
            scale: Vec3::ONE,
            rotation: Quat::from_rotation_y(yaw),
        };
        let map = Map {
            name: "Mini".into(),
            placements: vec![
                place(
                    "Models/quad/quad.owmdl",
                    "Models/quad/ModelLooks/red.owmat",
                    -2.0,
                    0.0,
                ),
                place(
                    "Models/quad/quad.owmdl",
                    "Models/quad/ModelLooks/plain.owmat",
                    2.0,
                    std::f32::consts::FRAC_PI_2,
                ),
                place("Models/absent/absent.owmdl", "", 0.0, 0.0),
            ],
            entities: Vec::new(),
            skipped_entities: 0,
            lights: Vec::new(),
        };
        let mut model = read(&sample_file()).unwrap();
        model.bones.clear();
        for mesh in &mut model.meshes {
            mesh.influences.clear();
        }
        let key = model.meshes[0].material;
        let assets = MapAssets {
            models: [("Models/quad/quad.owmdl".to_owned(), model)].into(),
            looks: [
                (
                    "Models/quad/ModelLooks/red.owmat".to_owned(),
                    [(key, "Materials/red.owmat".to_owned())].into(),
                ),
                (
                    "Models/quad/ModelLooks/plain.owmat".to_owned(),
                    [(key, "Materials/plain.owmat".to_owned())].into(),
                ),
            ]
            .into(),
            shaders: [("Materials/red.owmat".to_owned(), 0x21)].into(),
            opacity: Default::default(),
            layers: Default::default(),
            translucent: Default::default(),
            additive: Default::default(),
            screens: Default::default(),
            tints: Default::default(),
            part_volumes: Default::default(),
            volumes: Default::default(),
            base_colors: [(
                "Materials/red.owmat".to_owned(),
                "Textures/red.dds".to_owned(),
            )]
            .into(),
            occlusion: Default::default(),
            normals: Default::default(),
            surfaces: Default::default(),
            projections: Default::default(),
            textures: [(
                "Textures/red.dds".to_owned(),
                solid_dds(Format::Bc1Srgb, 8, [255, 0, 0]),
            )]
            .into(),
        };
        (map, assets)
    }

    #[test]
    fn occlusion_and_lights_travel_to_the_scene_loader() {
        use crate::owmap::{Light, LightKind};
        use client_assets::texture::{Format, testing::solid_dds};
        use glam::Vec3;
        let (mut map, mut assets) = mini_map();
        assets
            .occlusion
            .insert("Materials/red.owmat".into(), ("Textures/ao.dds".into(), 1));
        assets.textures.insert(
            "Textures/ao.dds".into(),
            solid_dds(Format::Rgba8, 8, [128, 0, 0]),
        );
        assets
            .surfaces
            .insert("Materials/red.owmat".into(), "Textures/s.dds".into());
        assets.textures.insert(
            "Textures/s.dds".into(),
            solid_dds(Format::Rgba8, 8, [128, 40, 40]),
        );
        assets
            .normals
            .insert("Materials/red.owmat".into(), "Textures/n.dds".into());
        assets.textures.insert(
            "Textures/n.dds".into(),
            solid_dds(Format::Rgba8, 8, [200, 100, 0]),
        );
        assets
            .projections
            .insert(0x0C00_0000_0000_2609, "Textures/cookie.dds".into());
        assets.textures.insert(
            "Textures/cookie.dds".into(),
            solid_dds(Format::Rgba8Srgb, 8, [255, 255, 255]),
        );
        let point = Light {
            translation: Vec3::new(1.0, 2.0, 3.0),
            rotation: Quat::IDENTITY,
            kind: LightKind::Point,
            fov: -1.0,
            color: Vec3::new(2.0, 4.0, 5.0),
            intensity: 0.5,
            projections: [0, 0],
        };
        let spot = Light {
            kind: LightKind::Frustum,
            fov: 40.0,
            projections: [0x0C00_0000_0000_2609, 0],
            rotation: Quat::from_rotation_x(-1.0),
            ..point.clone()
        };
        map.lights = vec![point, spot];
        let (glb, report) = map_to_glb(&map, &assets);
        assert_eq!((report.lights, report.projected_lights), (2, 1));
        assert_eq!(report.occluded_materials, 1);
        assert_eq!(
            report.placements, 2,
            "les lumières ne comptent pas comme placements"
        );
        let scene = client_assets::model::load_glb_scene(&glb).expect("scène lisible");
        assert_eq!(scene.instances.len(), 2);
        let occlusion = scene.materials[0].occlusion.expect("occlusion");
        assert_eq!(scene.textures[occlusion].level(0)[0], 128);
        assert!(scene.materials[0].occlusion_uv1, "second jeu d'UV");
        assert_eq!(report.relief_materials, 1);
        assert_eq!(report.shiny_materials, 1);
        let surface = scene.materials[0].surface.expect("surface");
        assert_eq!(scene.textures[surface].level(0)[..2], [128, 40]);
        let normals = scene.materials[0].normals.expect("normales");
        assert_eq!(scene.textures[normals].level(0)[..2], [200, 100]);
        let tangent = scene.meshes[0].vertices[0].tangent;
        assert_eq!(tangent[3].abs(), 127, "sens de la bitangente : {tangent:?}");
        assert_eq!(scene.skipped_occlusion, 0);
        assert_eq!(scene.lights.len(), 2);
        let (point, spot) = (&scene.lights[0], &scene.lights[1]);
        assert_eq!(point.position, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(point.radiance, [1.0, 2.0, 2.5], "valeurs du jeu gardées");
        assert_eq!(
            (point.cone, point.projected, point.projection),
            (None, false, None)
        );
        let cone = spot.cone.expect("cône");
        assert!((cone - 20f32.to_radians()).abs() < 1e-5, "demi-angle");
        assert!(spot.projected && spot.projection.is_some());
        assert!(spot.rotation.abs_diff_eq(Quat::from_rotation_x(-1.0), 1e-5));
        // La collision ignore les nœuds de lumière.
        assert!(map_collision(&glb).is_ok());
    }

    #[test]
    fn decal_masks_travel_to_the_scene_loader() {
        use client_assets::texture::{Format, testing::solid_dds};
        let (map, mut assets) = mini_map();
        assets.opacity.insert(
            "Materials/red.owmat".into(),
            ("Textures/mask.dds".into(), 0),
        );
        assets.textures.insert(
            "Textures/mask.dds".into(),
            solid_dds(Format::Rgba8, 8, [0, 0, 0]),
        );
        let (glb, report) = map_to_glb(&map, &assets);
        assert_eq!(report.textures, 2, "couleur et masque embarqués");
        let gltf = gltf::Gltf::from_slice(&glb).expect("glTF valide");
        let material = gltf.materials().next().unwrap();
        assert_eq!(material.alpha_mode(), gltf::material::AlphaMode::Mask);
        let scene = client_assets::model::load_glb_scene(&glb).expect("scène lisible");
        let material = &scene.materials[0];
        let (base, mask) = (material.base_color.unwrap(), material.opacity.unwrap());
        assert_ne!(base, mask);
        let cut = scene.textures[base]
            .with_opacity(&scene.textures[mask], material.opacity_channel)
            .expect("mêmes dimensions");
        assert!(
            cut.level(0).as_chunks::<4>().0.iter().all(|p| p[3] == 0),
            "masque noir : tout découpé"
        );
    }

    #[test]
    fn translucent_materials_blend() {
        let (map, mut assets) = mini_map();
        assets.translucent.insert("Materials/red.owmat".into(), 0.4);
        let (glb, _) = map_to_glb(&map, &assets);
        let scene = client_assets::model::load_glb_scene(&glb).expect("scène lisible");
        assert_eq!(scene.materials[0].translucent, Some(0.4));
        let gltf = gltf::Gltf::from_slice(&glb).unwrap();
        assert_eq!(
            gltf.materials().next().unwrap().alpha_mode(),
            gltf::material::AlphaMode::Blend
        );
    }

    #[test]
    fn second_colour_layers_travel_to_the_scene_loader() {
        use client_assets::texture::{Format, testing::solid_dds};
        let (map, mut assets) = mini_map();
        assets
            .layers
            .insert("Materials/red.owmat".into(), "Textures/layer.dds".into());
        assets.textures.insert(
            "Textures/layer.dds".into(),
            solid_dds(Format::Rgba8, 8, [9, 9, 9]),
        );
        let (glb, _) = map_to_glb(&map, &assets);
        let scene = client_assets::model::load_glb_scene(&glb).expect("scène lisible");
        let material = &scene.materials[0];
        let (base, layer) = (material.base_color.unwrap(), material.layer.unwrap());
        assert_ne!(base, layer);
        assert_eq!(scene.textures[layer].level(0)[0], 9);
    }

    #[test]
    fn collision_volumes_keep_their_rules() {
        use promethee_sim::collision::flags;
        let (map, mut assets) = mini_map();
        let rules = flags::NO_WALK | flags::PLAYER_ONLY;
        assets.volumes.insert("Materials/red.owmat".into(), rules);
        let (glb, _) = map_to_glb(&map, &assets);
        let scene = client_assets::model::load_glb_scene(&glb).expect("scène lisible");
        assert_eq!(scene.materials[0].volume, rules);
        let collision = map_collision(&glb).unwrap();
        // Placement « red » : règles ; placement « plain » : aucune.
        let per_model = collision.triangles().len() / 2;
        let marked = collision.flags().iter().filter(|f| **f == rules).count();
        assert_eq!(marked, per_model, "{:?}", collision.flags());
        assert_eq!(collision.flags().len() - marked, per_model);
        let back =
            promethee_sim::collision::CollisionMesh::from_bytes(&collision.to_bytes()).unwrap();
        assert_eq!(back.flags(), collision.flags());
    }

    #[test]
    fn map_collision_holds_every_placed_triangle() {
        let (map, assets) = mini_map();
        let (glb, _) = map_to_glb(&map, &assets);
        let collision = map_collision(&glb).unwrap();
        let model = &assets.models["Models/quad/quad.owmdl"];
        let per_model: usize = model.meshes.iter().map(|m| m.triangles.len()).sum();
        assert_eq!(
            collision.triangles().len(),
            per_model * 2,
            "deux placements"
        );
        let back =
            promethee_sim::collision::CollisionMesh::from_bytes(&collision.to_bytes()).unwrap();
        assert_eq!(back.triangles(), collision.triangles());
    }

    #[test]
    fn hero_gets_the_materials_and_textures_of_its_model_look() {
        let (_, assets) = mini_map();
        let model = &assets.models["Models/quad/quad.owmdl"];
        let look = &assets.looks["Models/quad/ModelLooks/red.owmat"];
        let (glb, report) = to_glb_with(model, &assets, look, &[]);
        assert_eq!((report.materials, report.textures), (1, 1));
        let gltf = gltf::Gltf::from_slice(&glb).expect("glTF valide");
        let material = gltf
            .meshes()
            .next()
            .unwrap()
            .primitives()
            .next()
            .unwrap()
            .material();
        assert!(
            material
                .pbr_metallic_roughness()
                .base_color_texture()
                .is_some()
        );
        promethee_pack::inspect_glb(&glb).expect("accepté par promethee-pack");
        // Sans model look : matériaux provisoires, pas de texture.
        let (_, plain) = to_glb(model);
        assert_eq!(plain.textures, 0);
    }

    #[test]
    fn map_becomes_instances_sharing_geometry_with_their_own_looks() {
        let (map, assets) = mini_map();
        let (glb, report) = map_to_glb(&map, &assets);
        assert_eq!(
            report,
            MapReport {
                models: 1,
                placements: 2,
                missing: 1,
                materials: 1,
                textures: 1,
                untextured_parts: 1,
                ..MapReport::default()
            }
        );
        let gltf = gltf::Gltf::from_slice(&glb).expect("glTF valide");
        let meshes: Vec<_> = gltf.meshes().collect();
        assert_eq!(meshes.len(), 2, "un maillage par habillage");
        let first = meshes[0].primitives().next().unwrap();
        let second = meshes[1].primitives().next().unwrap();
        assert_eq!(
            first.get(&gltf::Semantic::Positions).unwrap().index(),
            second.get(&gltf::Semantic::Positions).unwrap().index(),
            "géométrie partagée"
        );
        assert_eq!(first.material().index(), Some(0));
        assert_eq!(second.material().index(), None);
        let image = gltf.images().next().unwrap();
        let gltf::image::Source::View { mime_type, .. } = image.source() else {
            panic!("image embarquée attendue");
        };
        assert_eq!(mime_type, client_assets::texture::DDS_MIME);
        let nodes: Vec<_> = gltf.nodes().collect();
        assert_eq!(nodes.len(), 2);
        let (translation, rotation, _) = nodes[1].transform().decomposed();
        assert_eq!(translation, [2.0, 0.0, 0.0]);
        assert!(
            (Quat::from_array(rotation).to_axis_angle().1 - std::f32::consts::FRAC_PI_2).abs()
                < 1e-5
        );
        assert!(
            gltf.skins().next().is_none(),
            "pas de squelette dans une carte"
        );
        promethee_pack::inspect_glb(&glb).expect("accepté par promethee-pack");
        if let Some(path) = std::env::var_os("PROMETHEE_WRITE_FIXTURE") {
            std::fs::write(path, &glb).unwrap();
        }
    }
}

/// Géométrie de collision d'une carte, tirée de son `.glb` : tous les
/// triangles de toutes les instances, dans le repère de la carte, avec les
/// sommets identiques fusionnés. Même géométrie que l'affichage.
pub fn map_collision(glb: &[u8]) -> Result<promethee_sim::collision::CollisionMesh, String> {
    map_collision_without(glb, &std::collections::BTreeSet::new())
}

/// Comme [`map_collision`], sans les parties dont le shader est dans
/// `ghosts` (hologrammes, voiles : on les traverse dans le jeu).
pub fn map_collision_without(
    glb: &[u8],
    ghosts: &std::collections::BTreeSet<u32>,
) -> Result<promethee_sim::collision::CollisionMesh, String> {
    let scene = client_assets::model::load_glb_scene(glb).map_err(|e| e.to_string())?;
    let mut vertices: Vec<[f32; 3]> = Vec::new();
    let mut index_of: std::collections::HashMap<[u32; 3], u32> = std::collections::HashMap::new();
    let mut triangles = Vec::new();
    let mut flags = Vec::new();
    for (look, transform) in &scene.instances {
        let look = &scene.looks[*look];
        let mesh = &scene.meshes[look.mesh];
        let world: Vec<u32> = mesh
            .vertices
            .iter()
            .map(|v| {
                let p = transform
                    .transform_point3(glam::Vec3::from(v.position))
                    .to_array();
                *index_of.entry(p.map(f32::to_bits)).or_insert_with(|| {
                    vertices.push(p);
                    (vertices.len() - 1) as u32
                })
            })
            .collect();
        for (part, range) in mesh.parts.iter().enumerate() {
            let material = look
                .materials
                .get(part)
                .copied()
                .flatten()
                .and_then(|m| scene.materials.get(m));
            if material
                .and_then(|m| m.shader)
                .is_some_and(|shader| ghosts.contains(&shader))
            {
                continue;
            }
            // Règles des volumes de collision, par matériau.
            let rules = material.map_or(0, |m| m.volume);
            let first = range.first_index as usize;
            let indices = &mesh.indices[first..first + range.index_count as usize];
            for t in indices.as_chunks::<3>().0 {
                triangles.push(t.map(|i| world[i as usize]));
                flags.push(rules);
            }
        }
    }
    Ok(promethee_sim::collision::CollisionMesh::with_flags(
        vertices, triangles, flags,
    ))
}
