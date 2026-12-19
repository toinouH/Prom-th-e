// SPDX-License-Identifier: MIT
//! Passe d'affichage d'un modèle (héros ou map) avec le shader `model.slang`.
//!
//! Le jeu décrit la scène ([`ModelScene`] : des instances, chacune un
//! maillage, une matrice et éventuellement les matériaux de ses parties) et
//! le point de vue ([`ModelCamera`]). La passe téléverse chaque maillage une
//! fois (gardé tant qu'une instance l'utilise), range les textures de
//! couleur dans des tableaux (voir [`crate::textures`]), regroupe les
//! instances par (tableau, maillage, partie), calcule la projection selon la
//! taille de chaque vue et dessine avec un tampon de profondeur à elle. Comme le triangle, elle s'insère dans
//! `Core2d` après la passe principale, sans aucun pipeline de matériaux Bevy.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use bevy::core_pipeline::{Core2d, Core2dSystems};
use bevy::math::{Mat4, Vec3};
use bevy::mesh::VertexBufferLayout;
use bevy::prelude::*;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_resource::{
    BindGroup, BindGroupEntry, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType,
    BlendState, Buffer, BufferBindingType, BufferDescriptor, BufferInitDescriptor, BufferUsages,
    CachedRenderPipelineId, ColorTargetState, ColorWrites, CompareFunction, DepthBiasState,
    DepthStencilState, Extent3d, Face, FragmentState, IndexFormat, LoadOp, MultisampleState,
    Operations, PipelineCache, PrimitiveState, RenderPassDepthStencilAttachment,
    RenderPassDescriptor, RenderPipelineDescriptor, Sampler, SamplerBindingType, ShaderStages,
    SpecializedRenderPipeline, SpecializedRenderPipelines, StoreOp, TextureDescriptor,
    TextureDimension, TextureFormat, TextureSampleType, TextureUsages, TextureView,
    TextureViewDescriptor, TextureViewDimension, VertexAttribute, VertexFormat, VertexState,
    VertexStepMode,
};
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::view::{Msaa, ViewTarget};
use bevy::render::{GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::Shader;
use client_assets::model::{ModelMesh, Vertex};
use client_assets::texture::TextureData;
use client_shaders::{MODEL, Stage, model};
use glam::camera::rh::{proj::directx::perspective, view::look_at_mat4};

use crate::textures::{self, TextureArrays};

const _: () = assert!(model::frame::GROUP == 0);
const _: () = assert!(model::base_colors::GROUP == 1 && model::base_color_sampler::GROUP == 1);

/// Format du tampon de profondeur de la passe.
const DEPTH_FORMAT: TextureFormat = TextureFormat::Depth32Float;

/// Matériau d'une partie de maillage.
#[derive(Clone, Debug, PartialEq)]
pub struct PartMaterial {
    /// Couleur multipliée à celle des sommets et de la texture (linéaire).
    pub color: [f32; 3],
    /// Texture de couleur ; partagée entre les instances.
    pub base_color: Option<Arc<TextureData>>,
    /// Partie non dessinée (matériau pas encore pris en charge).
    pub hidden: bool,
    /// Découpée selon l'alpha de sa texture (décalques) : les pixels sous
    /// 50 % ne sont pas dessinés, le reste est opaque. Dessinée comme une
    /// couche superposée (voir `overlay`).
    pub cutout: bool,
    /// Seconde couche de couleur, mêlée à `base_color` au pixel selon
    /// l'alpha des couleurs de sommet (1 : `base_color`, 0 : celle-ci).
    /// Doit avoir le même format, la même taille et les mêmes mipmaps que
    /// `base_color` (voir `TextureData::layer_pair`).
    pub second_color: Option<Arc<TextureData>>,
    /// Couche posée sur une autre surface (terrain, marquages) : dessinée
    /// après les surfaces opaques, mélangée selon l'alpha des sommets,
    /// légèrement avancée et sans écrire la profondeur. Évite que les deux
    /// surfaces confondues se disputent les pixels.
    pub overlay: bool,
    /// Opacité d'une surface translucide (vitre) : dessinée comme une
    /// couche superposée, mélangée avec cette opacité. `None` : opaque.
    pub translucent: Option<f32>,
    /// Mélange additif (hologrammes, cônes de lumière) : la couleur, non
    /// éclairée, s'ajoute à ce qu'il y a derrière. Dessinée avec les
    /// couches superposées, sans tri.
    pub additive: bool,
}

/// Un modèle placé dans la scène.
#[derive(Clone, Debug)]
pub struct ModelInstance {
    pub mesh: Arc<ModelMesh>,
    /// Repère du modèle → repère du monde (rotation et translation).
    pub transform: Mat4,
    /// Matériau de chaque partie du maillage. `None`, ou une partie sans
    /// entrée : couleur des sommets seule.
    pub materials: Option<Arc<[PartMaterial]>>,
}

impl ModelInstance {
    /// Instance sans matériau propre (couleur des sommets).
    pub fn new(mesh: Arc<ModelMesh>, transform: Mat4) -> Self {
        Self {
            mesh,
            transform,
            materials: None,
        }
    }
}

/// Scène à afficher. Vide : la passe ne dessine rien (et le triangle de
/// démonstration reprend sa place).
#[derive(Resource, Clone, Default, ExtractResource)]
#[extract_app(RenderApp)]
pub struct ModelScene {
    /// Instances fixes (la carte) : rangées une fois par la passe tant que
    /// l'`Arc` ne change pas. Pour en changer une, remplacer l'`Arc`.
    pub fixed: Arc<Vec<ModelInstance>>,
    /// Instances mobiles (héros, entités) : rangées à chaque image.
    pub instances: Vec<ModelInstance>,
}

impl ModelScene {
    /// Un seul modèle, à l'origine.
    pub fn single(mesh: Arc<ModelMesh>) -> Self {
        Self {
            instances: vec![ModelInstance::new(mesh, Mat4::IDENTITY)],
            ..Self::default()
        }
    }
}

/// Point de vue sur le modèle, dans le repère du modèle (Y vers le haut).
#[derive(Resource, Clone, Copy, Debug, PartialEq, ExtractResource)]
#[extract_app(RenderApp)]
pub struct ModelCamera {
    pub eye: Vec3,
    pub target: Vec3,
    /// Champ de vision vertical, en radians.
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
}

impl Default for ModelCamera {
    fn default() -> Self {
        Self {
            eye: Vec3::new(0.0, 1.0, 4.0),
            target: Vec3::new(0.0, 1.0, 0.0),
            fov_y: 40f32.to_radians(),
            near: 0.05,
            far: 500.0,
        }
    }
}

impl ModelCamera {
    /// Cadre une sphère (centre, rayon) vue depuis `direction` (normalisée).
    pub fn framing(center: Vec3, radius: f32, direction: Vec3) -> Self {
        let mut camera = Self::default();
        let radius = radius.max(0.01);
        let distance = radius / (camera.fov_y * 0.5).sin() * 1.15;
        camera.target = center;
        camera.eye = center + direction.normalize_or(Vec3::Z) * distance;
        camera.near = (distance - radius * 2.0).max(distance * 0.01);
        camera.far = distance + radius * 2.0;
        camera
    }

    /// Matrice vue-projection pour une vue de proportions `aspect`.
    /// Profondeur inversée : `near` → 1, `far` → 0. Avec un tampon en
    /// flottants 32 bits, la précision reste presque constante avec la
    /// distance (pas de scintillement des surfaces proches au loin).
    pub fn view_projection(&self, aspect: f32) -> Mat4 {
        let view = look_at_mat4(self.eye, self.target, Vec3::Y);
        let projection = perspective(self.fov_y, aspect.max(1e-3), self.far, self.near);
        projection * view
    }
}

/// Mesures de la préparation du rendu dans le journal, chaque seconde
/// (`--fps`) : temps, fiches visibles sur le total, appels de dessin.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, ExtractResource)]
#[extract_app(RenderApp)]
pub struct RenderStatsLog(pub bool);

/// Opacité des surfaces translucides imposée en jeu (F4 / F5), à la place
/// de celle de leur matériau ; `None` : celle du matériau.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, ExtractResource)]
#[extract_app(RenderApp)]
pub struct TranslucentOpacity(pub Option<f32>);

/// Avancée des décalques et couches superposées vers l'œil, en mètres
/// (profondeur seule, leur place à l'écran ne change pas) : assez pour
/// qu'ils ne s'enfoncent pas dans un sol inégal, pas trop pour ne pas
/// passer devant un objet posé dessus. Choisie à l'œil, réglable en jeu.
#[derive(Resource, Clone, Copy, Debug, PartialEq, ExtractResource)]
#[extract_app(RenderApp)]
pub struct DecalLift(pub f32);

impl Default for DecalLift {
    fn default() -> Self {
        Self(0.05)
    }
}

#[derive(Resource, Clone)]
struct ModelShader(Handle<Shader>);

pub(crate) fn build(app: &mut App, shader: Handle<Shader>) {
    app.init_resource::<ModelScene>()
        .init_resource::<ModelCamera>()
        .init_resource::<RenderStatsLog>()
        .init_resource::<DecalLift>()
        .init_resource::<TranslucentOpacity>()
        .add_plugins((
            ExtractResourcePlugin::<ModelScene>::default(),
            ExtractResourcePlugin::<ModelCamera>::default(),
            ExtractResourcePlugin::<DecalLift>::default(),
            ExtractResourcePlugin::<TranslucentOpacity>::default(),
            ExtractResourcePlugin::<RenderStatsLog>::default(),
        ));

    let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render_app
        .insert_resource(ModelShader(shader))
        .allow_ambiguous_resource::<SpecializedRenderPipelines<ModelPipeline>>()
        .init_gpu_resource::<SpecializedRenderPipelines<ModelPipeline>>()
        .add_systems(RenderStartup, (init_model_pipeline, forget_model_views))
        .add_systems(
            Render,
            prepare_model
                .in_set(RenderSystems::Prepare)
                .ambiguous_with_all(),
        )
        .add_systems(
            Core2d,
            draw_model
                .after(Core2dSystems::MainPass)
                .before(Core2dSystems::EarlyPostProcess),
        );
}

/// Ressources GPU de la passe. Recréées à chaque `RenderStartup`, donc aussi
/// après une reprise du rendu sur un nouveau périphérique.
#[derive(Resource)]
struct ModelPipeline {
    layout: BindGroupLayoutDescriptor,
    textures_layout: BindGroupLayoutDescriptor,
    shader: Handle<Shader>,
    uniform: Buffer,
    sampler: Sampler,
    bind_group: Option<BindGroup>,
    /// Maillages téléversés, par adresse de leur `Arc`.
    meshes: HashMap<usize, GpuMesh>,
    /// Textures de couleur de la scène, rangées en tableaux.
    textures: Option<TextureArrays>,
    instances: Option<Buffer>,
    /// Lots de la frame, triés par tableau de textures.
    batches: Vec<Batch>,
    /// Lots de la carte, rangés une fois.
    fixed: Option<FixedCache>,
    /// Textures de couleur de la carte.
    fixed_textures: HashMap<usize, Arc<TextureData>>,
    /// Maillages des instances mobiles à la dernière image.
    mobile_meshes: Vec<usize>,
    /// Numéro des tableaux de textures (change à chaque reconstruction).
    texture_generation: usize,
    /// Fiches écrites à la dernière image (réécrites seulement si elles changent).
    bytes: Vec<u8>,
    /// Proportions de la dernière vue.
    aspect: f32,
    stats: PrepareStats,
    stats_started: Option<std::time::Instant>,
}

/// Un appel de dessin : une partie d'un maillage, ses instances, et le
/// tableau où elles lisent leur texture.
struct Batch {
    overlay: bool,
    array: usize,
    mesh: usize,
    part: usize,
    instances: std::ops::Range<u32>,
}

struct GpuMesh {
    /// Garde l'`Arc` vivant : son adresse sert de clé.
    _source: Arc<ModelMesh>,
    vertices: Buffer,
    indices: Buffer,
    /// Plage d'indices de chaque partie.
    parts: Vec<std::ops::Range<u32>>,
}

/// Taille d'une instance : une matrice 4×4 de `f32`, la couleur (rgb) et la
/// couche de texture (a), puis les options (seuil de découpe, 3 réservés).
const INSTANCE_SIZE: u64 = 96;
/// Flottants par instance.
const INSTANCE_FLOATS: usize = INSTANCE_SIZE as usize / 4;
/// Seuil de découpe des parties `cutout`.
/// Alpha sous lequel un pixel de décalque n'est pas dessiné (mélangé
/// au-dessus, par l'alpha de sa texture).
const CUTOFF: f32 = 1.0 / 255.0;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ModelKey {
    format: TextureFormat,
    samples: u32,
    /// Pipeline des couches superposées.
    overlay: bool,
}

/// Pipeline et profondeur propres à une vue.
#[derive(Component)]
struct ModelView {
    pipeline: CachedRenderPipelineId,
    overlay: CachedRenderPipelineId,
    key: ModelKey,
    depth: TextureView,
    depth_size: Extent3d,
}

fn init_model_pipeline(
    mut commands: Commands,
    device: Res<RenderDevice>,
    shader: Res<ModelShader>,
) {
    let layout = BindGroupLayoutDescriptor::new(
        "model_frame",
        &[BindGroupLayoutEntry {
            binding: model::frame::BINDING,
            visibility: ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    );
    let textures_layout = BindGroupLayoutDescriptor::new(
        "model_base_colors",
        &[
            BindGroupLayoutEntry {
                binding: model::base_colors::BINDING,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: model::base_color_sampler::BINDING,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Sampler(SamplerBindingType::Filtering),
                count: None,
            },
        ],
    );
    let uniform = device.create_buffer(&BufferDescriptor {
        label: Some("model_frame"),
        size: model::FrameParams::SIZE as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    commands.insert_resource(ModelPipeline {
        layout,
        textures_layout,
        shader: shader.0.clone(),
        uniform,
        sampler: textures::sampler(&device),
        bind_group: None,
        meshes: HashMap::new(),
        textures: None,
        instances: None,
        fixed: None,
        fixed_textures: HashMap::new(),
        mobile_meshes: Vec::new(),
        texture_generation: 0,
        bytes: Vec::new(),
        aspect: 16.0 / 9.0,
        stats: PrepareStats::default(),
        stats_started: None,
        batches: Vec::new(),
    });
}

/// Les identifiants de pipeline des vues ne valent que pour un périphérique.
fn forget_model_views(mut commands: Commands, views: Query<Entity, With<ModelView>>) {
    for entity in &views {
        commands.entity(entity).remove::<ModelView>();
    }
}

impl SpecializedRenderPipeline for ModelPipeline {
    type Key = ModelKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        let vertex = MODEL
            .entry_point(Stage::Vertex)
            .expect("model.slang : point d'entrée vertex");
        let fragment = MODEL
            .entry_point(Stage::Fragment)
            .expect("model.slang : point d'entrée fragment");
        let attribute = |location: u32, offset: u64, format| VertexAttribute {
            format,
            offset,
            shader_location: location,
        };
        RenderPipelineDescriptor {
            label: Some("model".into()),
            layout: vec![self.layout.clone(), self.textures_layout.clone()],
            vertex: VertexState {
                shader: self.shader.clone(),
                entry_point: Some(vertex.name.into()),
                buffers: vec![
                    VertexBufferLayout {
                        array_stride: Vertex::SIZE as u64,
                        step_mode: VertexStepMode::Vertex,
                        attributes: vec![
                            attribute(0, 0, VertexFormat::Float32x3),
                            attribute(1, 12, VertexFormat::Float32x3),
                            attribute(2, 24, VertexFormat::Float32x3),
                            attribute(3, 36, VertexFormat::Float32x2),
                            attribute(9, 44, VertexFormat::Float32),
                        ],
                    },
                    VertexBufferLayout {
                        array_stride: INSTANCE_SIZE,
                        step_mode: VertexStepMode::Instance,
                        // Matrice (4 colonnes), matériau (rgb + couche), options.
                        attributes: (0..6)
                            .map(|column| VertexAttribute {
                                format: VertexFormat::Float32x4,
                                offset: u64::from(column) * 16,
                                shader_location: if column < 5 { 4 + column } else { 10 },
                            })
                            .collect(),
                    },
                ],
                ..default()
            },
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                entry_point: Some(fragment.name.into()),
                targets: vec![Some(ColorTargetState {
                    format: key.format,
                    // Alpha prémultiplié : mélange classique (rgb × a, a) et
                    // additif (rgb, 0) dans la même passe.
                    blend: key
                        .overlay
                        .then_some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            primitive: PrimitiveState {
                // glTF : faces avant dans le sens antihoraire.
                cull_mode: Some(Face::Back),
                ..default()
            },
            depth_stencil: Some(DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(!key.overlay),
                // Profondeur inversée : plus grand = plus proche. Une couche
                // superposée passe à égalité et est un peu avancée.
                depth_compare: Some(if key.overlay {
                    CompareFunction::GreaterEqual
                } else {
                    CompareFunction::Greater
                }),
                stencil: default(),
                bias: if key.overlay {
                    DepthBiasState {
                        constant: 8,
                        slope_scale: 1.0,
                        clamp: 0.0,
                    }
                } else {
                    default()
                },
            }),
            multisample: MultisampleState {
                count: key.samples,
                ..default()
            },
            ..default()
        }
    }
}

/// Fiche d'une instance pour une partie, et sa sphère englobante (pour le
/// tri par champ de vision et la distance des surfaces translucides).
#[derive(Clone, Copy)]
struct Entry {
    record: [f32; INSTANCE_FLOATS],
    center: Vec3,
    radius: f32,
}

/// Clé d'un lot : (passe, tableau, maillage, partie). Passes : 0 opaque,
/// 1 couches superposées, décalques et additifs, 2 translucides.
type GroupKey = (u8, usize, usize, usize);

/// Instances rangées par lot.
#[derive(Default)]
struct Groups {
    batches: BTreeMap<GroupKey, Vec<Entry>>,
    /// Une entrée par instance translucide : triées à chaque image.
    translucent: Vec<(GroupKey, Entry)>,
}

/// Lots de la carte (instances fixes), rangés une fois tant que la carte,
/// les tableaux de textures et l'opacité imposée ne changent pas.
struct FixedCache {
    scene: usize,
    textures: usize,
    opacity: Option<f32>,
    groups: Groups,
}

/// Mesures de la préparation, écrites dans le journal avec `--fps`.
#[derive(Default, Clone, Copy)]
struct PrepareStats {
    frames: u32,
    time: std::time::Duration,
    longest: std::time::Duration,
    instances: usize,
    visible: usize,
    batches: usize,
    uploads: u32,
    rebuilds: u32,
}

fn mesh_key(mesh: &Arc<ModelMesh>) -> usize {
    Arc::as_ptr(mesh) as usize
}

/// Sphère englobante d'une instance, en coordonnées du monde.
fn bounding_sphere(instance: &ModelInstance) -> (Vec3, f32) {
    let [min, max] = instance.mesh.bounds.map(Vec3::from);
    let center = instance.transform.transform_point3((min + max) * 0.5);
    let scale = [
        instance.transform.x_axis,
        instance.transform.y_axis,
        instance.transform.z_axis,
    ]
    .iter()
    .map(|axis| axis.truncate().length())
    .fold(0.0, f32::max);
    (center, (max - min).length() * 0.5 * scale)
}

/// Cône de vision : plans des côtés de la vue (normales vers l'intérieur)
/// et plan proche, pour écarter ce que la caméra ne voit pas.
pub(crate) struct Frustum {
    planes: [glam::Vec4; 5],
}

impl Frustum {
    /// Plans tirés de la matrice vue-projection (clip en z de 0 à w, comme
    /// DirectX ; profondeur inversée : le plan lointain est écarté, la
    /// distance est bornée ailleurs).
    pub(crate) fn new(view_projection: Mat4, eye: Vec3, forward: Vec3) -> Self {
        let row = |i: usize| view_projection.row(i);
        let normalize = |plane: glam::Vec4| plane / plane.truncate().length().max(1e-6);
        let forward = forward.normalize_or(Vec3::NEG_Z);
        Self {
            planes: [
                normalize(row(3) + row(0)),
                normalize(row(3) - row(0)),
                normalize(row(3) + row(1)),
                normalize(row(3) - row(1)),
                // Derrière l'œil.
                forward.extend(-forward.dot(eye)),
            ],
        }
    }

    /// Faux seulement si la sphère est entièrement hors du cône.
    pub(crate) fn sees(&self, center: Vec3, radius: f32) -> bool {
        self.planes
            .iter()
            .all(|plane| plane.truncate().dot(center) + plane.w >= -radius)
    }
}

/// Range des instances par lot (voir [`Groups`]).
fn group(
    instances: &[ModelInstance],
    arrays: &TextureArrays,
    opacity: Option<f32>,
    groups: &mut Groups,
) {
    for instance in instances {
        let mut record = [0f32; INSTANCE_FLOATS];
        record[..16].copy_from_slice(&instance.transform.to_cols_array());
        let (center, radius) = bounding_sphere(instance);
        for part in 0..instance.mesh.parts.len() {
            let material = instance
                .materials
                .as_ref()
                .and_then(|materials| materials.get(part));
            if material.is_some_and(|m| m.hidden) {
                continue;
            }
            let color = material.map_or([1.0; 3], |m| m.color);
            let slot = material
                .and_then(|m| m.base_color.as_ref())
                .map_or(arrays.white, |texture| arrays.slot(texture));
            record[16..19].copy_from_slice(&color);
            record[19] = slot.layer as f32;
            record[20] = if material.is_some_and(|m| m.cutout) {
                CUTOFF
            } else {
                0.0
            };
            // Seconde couche : couche + 1 si elle est dans le même tableau
            // (sinon 0, la première couche seule).
            record[22] = material
                .and_then(|m| m.second_color.as_ref())
                .map(|texture| arrays.slot(texture))
                .filter(|second| second.array == slot.array && slot != arrays.white)
                .map_or(0.0, |second| second.layer as f32 + 1.0);
            // Décalques découpés : posés sur une autre surface, dessinés
            // comme les couches superposées (après, légèrement avancés, sans
            // écrire la profondeur) pour ne pas se disputer les pixels.
            // Opacité d'une vitre (0 : alpha des sommets, couches superposées),
            // éventuellement imposée en jeu.
            let translucent = material
                .and_then(|m| m.translucent)
                .map(|own| opacity.unwrap_or(own).clamp(0.01, 1.0));
            record[21] = translucent.unwrap_or(0.0);
            let additive = material.is_some_and(|m| m.additive);
            let pass = if translucent.is_some() && !additive {
                2
            } else if material.is_some_and(|m| m.overlay || m.cutout) || additive {
                1
            } else {
                0
            };
            // Mode de sortie : 0 opaque, 1 mélangé (alpha prémultiplié),
            // 2 additif.
            record[23] = match (pass, additive) {
                (_, true) => 2.0,
                (0, false) => 0.0,
                _ => 1.0,
            };
            let entry = Entry {
                record,
                center,
                radius,
            };
            let key = (pass, slot.array, mesh_key(&instance.mesh), part);
            if pass == 2 {
                groups.translucent.push((key, entry));
            } else {
                groups.batches.entry(key).or_default().push(entry);
            }
        }
    }
}

/// Téléverse les maillages nouveaux, libère ceux qui ne servent plus, range
/// les instances par lot et écrit celles que la caméra peut voir.
///
/// Les instances fixes (la carte, [`ModelScene::fixed`]) ne sont rangées
/// qu'une fois tant que la carte ne change pas ; à chaque image, seules
/// leurs fiches visibles sont recopiées, avec les instances mobiles. Le
/// tampon n'est réécrit que si ce qui est visible a changé.
#[expect(clippy::too_many_arguments, reason = "état de la passe")]
fn upload_scene(
    device: &RenderDevice,
    queue: &RenderQueue,
    pipeline_cache: &PipelineCache,
    pipeline: &mut ModelPipeline,
    scene: &ModelScene,
    camera: &ModelCamera,
    aspect: f32,
    opacity: Option<f32>,
) {
    let started = std::time::Instant::now();
    let fixed_key = Arc::as_ptr(&scene.fixed) as *const () as usize;
    let all = || scene.fixed.iter().chain(&scene.instances);

    // Maillages : la carte n'est parcourue que quand elle change ; les
    // instances mobiles, à chaque image (quelques-unes).
    let fixed_changed = pipeline
        .fixed
        .as_ref()
        .is_none_or(|cache| cache.scene != fixed_key);
    let mut mobile_meshes: Vec<usize> = scene.instances.iter().map(|i| mesh_key(&i.mesh)).collect();
    mobile_meshes.sort_unstable();
    mobile_meshes.dedup();
    if fixed_changed || mobile_meshes != pipeline.mobile_meshes {
        let used: std::collections::HashSet<usize> = all().map(|i| mesh_key(&i.mesh)).collect();
        pipeline.meshes.retain(|address, _| used.contains(address));
        for instance in all() {
            let mesh = &instance.mesh;
            pipeline
                .meshes
                .entry(mesh_key(mesh))
                .or_insert_with(|| GpuMesh {
                    _source: mesh.clone(),
                    vertices: device.create_buffer_with_data(&BufferInitDescriptor {
                        label: Some("model_vertices"),
                        contents: &mesh.vertex_bytes(),
                        usage: BufferUsages::VERTEX,
                    }),
                    indices: device.create_buffer_with_data(&BufferInitDescriptor {
                        label: Some("model_indices"),
                        contents: &mesh.index_bytes(),
                        usage: BufferUsages::INDEX,
                    }),
                    parts: mesh
                        .parts
                        .iter()
                        .map(|part| part.first_index..part.first_index + part.index_count)
                        .collect(),
                });
        }
        pipeline.mobile_meshes = mobile_meshes;
    }

    // Textures de couleur : rangées de nouveau si l'ensemble a changé.
    let mut used: HashMap<usize, Arc<TextureData>> = HashMap::new();
    let textured = |instances: &mut dyn Iterator<Item = &ModelInstance>,
                    used: &mut HashMap<usize, Arc<TextureData>>| {
        for instance in instances {
            for material in instance.materials.iter().flat_map(|m| m.iter()) {
                for texture in [&material.base_color, &material.second_color]
                    .into_iter()
                    .flatten()
                {
                    used.entry(textures::key(texture))
                        .or_insert_with(|| texture.clone());
                }
            }
        }
    };
    if fixed_changed {
        let mut fixed_textures = HashMap::new();
        textured(&mut scene.fixed.iter(), &mut fixed_textures);
        pipeline.fixed_textures = fixed_textures;
    }
    used.extend(pipeline.fixed_textures.iter().map(|(k, v)| (*k, v.clone())));
    textured(&mut scene.instances.iter(), &mut used);
    let mut signature: Vec<usize> = used.keys().copied().collect();
    signature.sort_unstable();
    if pipeline
        .textures
        .as_ref()
        .is_none_or(|arrays| !arrays.covers(&signature))
    {
        let layout = pipeline_cache.get_bind_group_layout(&pipeline.textures_layout);
        let arrays = TextureArrays::build(
            device,
            queue,
            &layout,
            &pipeline.sampler,
            used.into_values().collect(),
        );
        info!("modèles : {}", arrays.summary);
        pipeline.textures = Some(arrays);
        pipeline.texture_generation += 1;
    }
    let arrays = pipeline.textures.as_ref().expect("tableaux de textures");

    // Lots de la carte, rangés de nouveau seulement si nécessaire.
    if pipeline.fixed.as_ref().is_none_or(|cache| {
        cache.scene != fixed_key
            || cache.textures != pipeline.texture_generation
            || cache.opacity != opacity
    }) {
        let mut groups = Groups::default();
        group(&scene.fixed, arrays, opacity, &mut groups);
        pipeline.fixed = Some(FixedCache {
            scene: fixed_key,
            textures: pipeline.texture_generation,
            opacity,
            groups,
        });
        pipeline.stats.rebuilds += 1;
    }
    let mut mobile = Groups::default();
    group(&scene.instances, arrays, opacity, &mut mobile);
    let fixed = &pipeline.fixed.as_ref().expect("lots de la carte").groups;

    // Ce que la caméra peut voir.
    let frustum = Frustum::new(
        camera.view_projection(aspect),
        camera.eye,
        camera.target - camera.eye,
    );
    let visible = |entry: &Entry| frustum.sees(entry.center, entry.radius);

    // Lots opaques et superposés : carte et mobiles, par (passe, tableau,
    // maillage, partie) pour changer de tableau aussi rarement que possible.
    let mut keys: Vec<(GroupKey, u8)> = fixed
        .batches
        .keys()
        .map(|k| (*k, 0))
        .chain(mobile.batches.keys().map(|k| (*k, 1)))
        .collect();
    keys.sort_unstable();
    let mut batches = Vec::with_capacity(keys.len());
    let mut bytes = Vec::with_capacity(pipeline.bytes.len());
    let mut next = 0u32;
    let mut count = 0usize;
    let mut push =
        |key: GroupKey, entries: &mut dyn Iterator<Item = &Entry>, bytes: &mut Vec<u8>| {
            let start = next;
            for entry in entries {
                for value in entry.record {
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
                next += 1;
            }
            if next > start {
                let (pass, array, mesh, part) = key;
                batches.push(Batch {
                    overlay: pass > 0,
                    array,
                    mesh,
                    part,
                    instances: start..next,
                });
            }
        };
    for (key, source) in keys {
        let entries = if source == 0 {
            &fixed.batches[&key]
        } else {
            &mobile.batches[&key]
        };
        count += entries.len();
        push(key, &mut entries.iter().filter(|e| visible(e)), &mut bytes);
    }
    // Translucides visibles, de la plus lointaine à la plus proche.
    let mut translucent: Vec<&(GroupKey, Entry)> = fixed
        .translucent
        .iter()
        .chain(&mobile.translucent)
        .filter(|(_, e)| visible(e))
        .collect();
    count += fixed.translucent.len() + mobile.translucent.len();
    translucent.sort_by(|(_, a), (_, b)| {
        b.center
            .distance_squared(camera.eye)
            .total_cmp(&a.center.distance_squared(camera.eye))
    });
    for (key, entry) in translucent {
        push(*key, &mut std::iter::once(entry), &mut bytes);
    }
    pipeline.batches = batches;

    let stats = &mut pipeline.stats;
    stats.instances = count;
    stats.visible = next as usize;
    stats.batches = pipeline.batches.len();
    if !bytes.is_empty() && bytes != pipeline.bytes {
        let needed = bytes.len() as u64;
        if pipeline
            .instances
            .as_ref()
            .is_none_or(|buffer| buffer.size() < needed)
        {
            pipeline.instances = Some(device.create_buffer(&BufferDescriptor {
                label: Some("model_instances"),
                size: needed.next_power_of_two().max(INSTANCE_SIZE * 16),
                usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        if let Some(buffer) = &pipeline.instances {
            queue.write_buffer(buffer, 0, &bytes);
        }
        pipeline.bytes = bytes;
        stats.uploads += 1;
    }
    let elapsed = started.elapsed();
    stats.frames += 1;
    stats.time += elapsed;
    stats.longest = stats.longest.max(elapsed);
}

#[expect(clippy::too_many_arguments, reason = "système de préparation Bevy")]
fn prepare_model(
    mut commands: Commands,
    device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    mut pipelines: ResMut<SpecializedRenderPipelines<ModelPipeline>>,
    mut pipeline: ResMut<ModelPipeline>,
    queue: Res<RenderQueue>,
    scene: Res<ModelScene>,
    (camera, opacity, log): (
        Res<ModelCamera>,
        Res<TranslucentOpacity>,
        Res<RenderStatsLog>,
    ),
    views: Query<(Entity, &ViewTarget, &Msaa, Option<&ModelView>)>,
) {
    if let Some((_, target, _, _)) = views.iter().next() {
        let size = target.main_texture().size();
        pipeline.aspect = size.width as f32 / size.height.max(1) as f32;
    }
    let aspect = pipeline.aspect;
    upload_scene(
        &device,
        &queue,
        &pipeline_cache,
        &mut pipeline,
        &scene,
        &camera,
        aspect,
        opacity.0,
    );
    if log.0 {
        let now = std::time::Instant::now();
        let started = *pipeline.stats_started.get_or_insert(now);
        if now - started >= std::time::Duration::from_secs(1) {
            let s = pipeline.stats;
            info!(
                "rendu : préparation {:.2} ms en moyenne ({:.2} ms au plus), \
                 {} fiches visibles sur {}, {} appels de dessin, \
                 {} envois d'instances, {} rangements de la carte",
                s.time.as_secs_f64() * 1000.0 / f64::from(s.frames.max(1)),
                s.longest.as_secs_f64() * 1000.0,
                s.visible,
                s.instances,
                s.batches,
                s.uploads,
                s.rebuilds
            );
            pipeline.stats = PrepareStats::default();
            pipeline.stats_started = Some(now);
        }
    }
    if pipeline.batches.is_empty() {
        return;
    }
    if pipeline.bind_group.is_none() {
        pipeline.bind_group = Some(device.create_bind_group(
            "model_frame",
            &pipeline_cache.get_bind_group_layout(&pipeline.layout),
            &[BindGroupEntry {
                binding: model::frame::BINDING,
                resource: pipeline.uniform.as_entire_binding(),
            }],
        ));
    }

    for (entity, target, msaa, current) in &views {
        let key = ModelKey {
            format: target.main_texture_format(),
            samples: msaa.samples(),
            overlay: false,
        };
        let size = target.main_texture().size();
        if current.is_some_and(|view| view.key == key && view.depth_size == size) {
            continue;
        }
        let id = pipelines.specialize(&pipeline_cache, &pipeline, key);
        let overlay = pipelines.specialize(
            &pipeline_cache,
            &pipeline,
            ModelKey {
                overlay: true,
                ..key
            },
        );
        let depth = device
            .create_texture(&TextureDescriptor {
                label: Some("model_depth"),
                size,
                mip_level_count: 1,
                sample_count: key.samples,
                dimension: TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&TextureViewDescriptor::default());
        commands.entity(entity).insert(ModelView {
            pipeline: id,
            overlay,
            key,
            depth,
            depth_size: size,
        });
    }
}

fn draw_model(
    view: ViewQuery<(&ViewTarget, &ModelView)>,
    pipeline_cache: Res<PipelineCache>,
    pipeline: Res<ModelPipeline>,
    camera: Res<ModelCamera>,
    lift: Option<Res<DecalLift>>,
    queue: Res<RenderQueue>,
    mut ctx: RenderContext,
) {
    let (target, model_view) = view.into_inner();
    let (Some(instances), Some(bind_group), Some(arrays)) = (
        &pipeline.instances,
        &pipeline.bind_group,
        &pipeline.textures,
    ) else {
        return;
    };
    if pipeline.batches.is_empty() {
        return;
    }
    let (Some(render_pipeline), Some(overlay_pipeline)) = (
        pipeline_cache.get_render_pipeline(model_view.pipeline),
        pipeline_cache.get_render_pipeline(model_view.overlay),
    ) else {
        return; // pipelines encore en compilation
    };

    let size = model_view.depth_size;
    let view_projection = camera.view_projection(size.width as f32 / size.height.max(1) as f32);
    let light = (camera.eye - camera.target).normalize_or(Vec3::Z) + Vec3::new(0.3, 0.8, 0.0);
    let columns = view_projection.to_cols_array_2d();
    let params = model::FrameParams {
        view_proj_col0: columns[0],
        view_proj_col1: columns[1],
        view_proj_col2: columns[2],
        view_proj_col3: columns[3],
        light_direction: light.normalize().extend(0.0).to_array(),
        light_color: [0.85, 0.82, 0.78, 0.35],
        // w : avancée des décalques vers l'œil.
        eye: camera
            .eye
            .extend(lift.map_or(DecalLift::default().0, |l| l.0))
            .to_array(),
    };
    // Une seule vue dessine un modèle pour l'instant : un tampon partagé suffit.
    queue.write_buffer(&pipeline.uniform, 0, &params.to_bytes());

    let color_attachments = [Some(target.get_color_attachment())];
    let mut pass = ctx
        .command_encoder()
        .begin_render_pass(&RenderPassDescriptor {
            label: Some("model"),
            color_attachments: &color_attachments,
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: &model_view.depth,
                depth_ops: Some(Operations {
                    load: LoadOp::Clear(0.0),
                    store: StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    pass.set_pipeline(render_pipeline);
    pass.set_bind_group(model::frame::GROUP, bind_group, &[]);
    let (mut bound_array, mut bound_mesh, mut overlays) = (None, None, false);
    for batch in &pipeline.batches {
        if batch.overlay && !overlays {
            pass.set_pipeline(overlay_pipeline);
            overlays = true;
        }
        let (Some(mesh), Some(textures)) = (
            pipeline.meshes.get(&batch.mesh),
            arrays.bind_groups.get(batch.array),
        ) else {
            continue;
        };
        let Some(indices) = mesh.parts.get(batch.part).filter(|r| !r.is_empty()) else {
            continue;
        };
        if bound_array != Some(batch.array) {
            pass.set_bind_group(model::base_colors::GROUP, textures, &[]);
            bound_array = Some(batch.array);
        }
        if bound_mesh != Some(batch.mesh) {
            pass.set_vertex_buffer(0, (*mesh.vertices).slice(..));
            pass.set_index_buffer((*mesh.indices).slice(..), IndexFormat::Uint32);
            bound_mesh = Some(batch.mesh);
        }
        // Les instances du lot sont désignées par le décalage du tampon,
        // pas par `first_instance` : rien ne dépend d'une fonction
        // optionnelle (GL, WebGPU sans `indirect-first-instance`).
        let start = u64::from(batch.instances.start) * INSTANCE_SIZE;
        let end = u64::from(batch.instances.end) * INSTANCE_SIZE;
        pass.set_vertex_buffer(1, (**instances).slice(start..end));
        pass.draw_indexed(indices.clone(), 0, 0..batch.instances.len() as u32);
    }
}

#[cfg(test)]
mod culling_tests {
    use super::*;

    #[test]
    fn frustum_keeps_what_the_camera_sees() {
        let camera = ModelCamera {
            eye: Vec3::ZERO,
            target: Vec3::NEG_Z,
            ..ModelCamera::default()
        };
        let frustum = Frustum::new(camera.view_projection(1.0), camera.eye, camera.target);
        assert!(frustum.sees(Vec3::new(0.0, 0.0, -10.0), 0.5), "devant");
        assert!(!frustum.sees(Vec3::new(0.0, 0.0, 10.0), 0.5), "derrière");
        assert!(
            !frustum.sees(Vec3::new(50.0, 0.0, -10.0), 0.5),
            "à droite, hors champ"
        );
        assert!(
            frustum.sees(Vec3::new(4.0, 0.0, -10.0), 1.0),
            "au bord, sphère à cheval"
        );
        assert!(
            frustum.sees(Vec3::new(0.0, 0.0, 1.0), 2.0),
            "autour de l'œil"
        );
    }

    #[test]
    fn bounding_sphere_follows_scale_and_position() {
        let mesh = Arc::new(ModelMesh {
            bounds: [[-1.0, -1.0, -1.0], [1.0, 1.0, 1.0]],
            ..Default::default()
        });
        let instance = ModelInstance::new(
            mesh,
            Mat4::from_scale_rotation_translation(Vec3::splat(2.0), Quat::IDENTITY, Vec3::X * 5.0),
        );
        let (center, radius) = bounding_sphere(&instance);
        assert!((center - Vec3::X * 5.0).length() < 1e-5);
        assert!((radius - 2.0 * 3f32.sqrt()).abs() < 1e-5);
    }
}
