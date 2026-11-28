// SPDX-License-Identifier: MIT
//! Passe d'affichage d'un modèle (héros ou map) avec le shader `model.slang`.
//!
//! Le jeu décrit la scène ([`ModelScene`] : des instances, chacune un
//! maillage et une matrice) et le point de vue ([`ModelCamera`]). La passe
//! téléverse chaque maillage une fois (gardé tant qu'une instance l'utilise),
//! regroupe les instances par maillage, calcule la projection selon la taille
//! de chaque vue et dessine avec un tampon de profondeur à elle. Comme le triangle, elle s'insère dans
//! `Core2d` après la passe principale, sans aucun pipeline de matériaux Bevy.

use std::collections::HashMap;
use std::sync::Arc;

use bevy::core_pipeline::{Core2d, Core2dSystems};
use bevy::math::{Mat4, Vec3};
use bevy::mesh::VertexBufferLayout;
use bevy::prelude::*;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_resource::{
    BindGroup, BindGroupEntry, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType,
    Buffer, BufferBindingType, BufferDescriptor, BufferInitDescriptor, BufferUsages,
    CachedRenderPipelineId, ColorTargetState, ColorWrites, CompareFunction, DepthStencilState,
    Extent3d, Face, FragmentState, IndexFormat, LoadOp, MultisampleState, Operations,
    PipelineCache, PrimitiveState, RenderPassDepthStencilAttachment, RenderPassDescriptor,
    RenderPipelineDescriptor, ShaderStages, SpecializedRenderPipeline, SpecializedRenderPipelines,
    StoreOp, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages, TextureView,
    TextureViewDescriptor, VertexAttribute, VertexFormat, VertexState, VertexStepMode,
};
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::view::{Msaa, ViewTarget};
use bevy::render::{GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::Shader;
use client_assets::model::{ModelMesh, Vertex};
use client_shaders::{MODEL, Stage, model};
use glam::camera::rh::{proj::directx::perspective, view::look_at_mat4};

const _: () = assert!(model::frame::GROUP == 0);

/// Format du tampon de profondeur de la passe.
const DEPTH_FORMAT: TextureFormat = TextureFormat::Depth32Float;

/// Un modèle placé dans la scène.
#[derive(Clone, Debug)]
pub struct ModelInstance {
    pub mesh: Arc<ModelMesh>,
    /// Repère du modèle → repère du monde (rotation et translation).
    pub transform: Mat4,
}

/// Scène à afficher. Vide : la passe ne dessine rien (et le triangle de
/// démonstration reprend sa place).
#[derive(Resource, Clone, Default, ExtractResource)]
#[extract_app(RenderApp)]
pub struct ModelScene {
    pub instances: Vec<ModelInstance>,
}

impl ModelScene {
    /// Un seul modèle, à l'origine.
    pub fn single(mesh: Arc<ModelMesh>) -> Self {
        Self {
            instances: vec![ModelInstance {
                mesh,
                transform: Mat4::IDENTITY,
            }],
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

    /// Matrice vue-projection pour une vue de proportions `aspect`
    /// (profondeur 0..1 de wgpu).
    pub fn view_projection(&self, aspect: f32) -> Mat4 {
        let view = look_at_mat4(self.eye, self.target, Vec3::Y);
        let projection = perspective(self.fov_y, aspect.max(1e-3), self.near, self.far);
        projection * view
    }
}

#[derive(Resource, Clone)]
struct ModelShader(Handle<Shader>);

pub(crate) fn build(app: &mut App, shader: Handle<Shader>) {
    app.init_resource::<ModelScene>()
        .init_resource::<ModelCamera>()
        .add_plugins((
            ExtractResourcePlugin::<ModelScene>::default(),
            ExtractResourcePlugin::<ModelCamera>::default(),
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
    shader: Handle<Shader>,
    uniform: Buffer,
    bind_group: Option<BindGroup>,
    /// Maillages téléversés, par adresse de leur `Arc`.
    meshes: HashMap<usize, GpuMesh>,
    instances: Option<Buffer>,
    /// Lots de la frame : maillage et plage d'instances.
    batches: Vec<(usize, std::ops::Range<u32>)>,
}

struct GpuMesh {
    /// Garde l'`Arc` vivant : son adresse sert de clé.
    _source: Arc<ModelMesh>,
    vertices: Buffer,
    indices: Buffer,
    index_count: u32,
}

/// Taille d'une instance : une matrice 4×4 de `f32`.
const INSTANCE_SIZE: u64 = 64;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ModelKey {
    format: TextureFormat,
    samples: u32,
}

/// Pipeline et profondeur propres à une vue.
#[derive(Component)]
struct ModelView {
    pipeline: CachedRenderPipelineId,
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
    let uniform = device.create_buffer(&BufferDescriptor {
        label: Some("model_frame"),
        size: model::FrameParams::SIZE as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    commands.insert_resource(ModelPipeline {
        layout,
        shader: shader.0.clone(),
        uniform,
        bind_group: None,
        meshes: HashMap::new(),
        instances: None,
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
        let attribute = |location: u32, offset: u64| VertexAttribute {
            format: VertexFormat::Float32x3,
            offset,
            shader_location: location,
        };
        RenderPipelineDescriptor {
            label: Some("model".into()),
            layout: vec![self.layout.clone()],
            vertex: VertexState {
                shader: self.shader.clone(),
                entry_point: Some(vertex.name.into()),
                buffers: vec![
                    VertexBufferLayout {
                        array_stride: Vertex::SIZE as u64,
                        step_mode: VertexStepMode::Vertex,
                        attributes: vec![attribute(0, 0), attribute(1, 12), attribute(2, 24)],
                    },
                    VertexBufferLayout {
                        array_stride: INSTANCE_SIZE,
                        step_mode: VertexStepMode::Instance,
                        attributes: (0..4)
                            .map(|column| VertexAttribute {
                                format: VertexFormat::Float32x4,
                                offset: u64::from(column) * 16,
                                shader_location: 3 + column,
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
                    blend: None,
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
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Less),
                stencil: default(),
                bias: default(),
            }),
            multisample: MultisampleState {
                count: key.samples,
                ..default()
            },
            ..default()
        }
    }
}

/// Téléverse les maillages nouveaux, libère ceux qui ne servent plus, écrit
/// les instances regroupées par maillage.
fn upload_scene(
    device: &RenderDevice,
    queue: &RenderQueue,
    pipeline: &mut ModelPipeline,
    scene: &ModelScene,
) {
    let key = |mesh: &Arc<ModelMesh>| Arc::as_ptr(mesh) as usize;
    pipeline
        .meshes
        .retain(|address, _| scene.instances.iter().any(|i| key(&i.mesh) == *address));
    for instance in &scene.instances {
        let mesh = &instance.mesh;
        pipeline.meshes.entry(key(mesh)).or_insert_with(|| GpuMesh {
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
            index_count: mesh.indices.len() as u32,
        });
    }

    // Instances triées par maillage : un appel de dessin par maillage.
    let mut sorted: Vec<&ModelInstance> = scene.instances.iter().collect();
    sorted.sort_by_key(|instance| key(&instance.mesh));
    pipeline.batches.clear();
    let mut bytes = Vec::with_capacity(sorted.len() * INSTANCE_SIZE as usize);
    for (index, instance) in sorted.iter().enumerate() {
        let index = index as u32;
        let address = key(&instance.mesh);
        match pipeline.batches.last_mut() {
            Some((last, range)) if *last == address => range.end = index + 1,
            _ => pipeline.batches.push((address, index..index + 1)),
        }
        for value in instance.transform.to_cols_array() {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
    }
    if bytes.is_empty() {
        return;
    }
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
    views: Query<(Entity, &ViewTarget, &Msaa, Option<&ModelView>)>,
) {
    upload_scene(&device, &queue, &mut pipeline, &scene);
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
        };
        let size = target.main_texture().size();
        if current.is_some_and(|view| view.key == key && view.depth_size == size) {
            continue;
        }
        let id = pipelines.specialize(&pipeline_cache, &pipeline, key);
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
    queue: Res<RenderQueue>,
    mut ctx: RenderContext,
) {
    let (target, model_view) = view.into_inner();
    let (Some(instances), Some(bind_group)) = (&pipeline.instances, &pipeline.bind_group) else {
        return;
    };
    if pipeline.batches.is_empty() {
        return;
    }
    let Some(render_pipeline) = pipeline_cache.get_render_pipeline(model_view.pipeline) else {
        return; // pipeline encore en compilation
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
                    load: LoadOp::Clear(1.0),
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
    pass.set_vertex_buffer(1, (**instances).slice(..));
    for (address, range) in &pipeline.batches {
        let Some(mesh) = pipeline.meshes.get(address) else {
            continue;
        };
        pass.set_vertex_buffer(0, (*mesh.vertices).slice(..));
        pass.set_index_buffer((*mesh.indices).slice(..), IndexFormat::Uint32);
        pass.draw_indexed(0..mesh.index_count, 0, range.clone());
    }
}
