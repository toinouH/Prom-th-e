// SPDX-License-Identifier: MIT
//! Passe d'affichage d'un modèle (héros ou map) avec le shader `model.slang`.
//!
//! Le jeu choisit le modèle ([`ShownModel`]) et le point de vue
//! ([`ModelCamera`]) ; la passe téléverse le maillage quand il change,
//! calcule la projection selon la taille de chaque vue et dessine avec un
//! tampon de profondeur à elle. Comme le triangle, elle s'insère dans
//! `Core2d` après la passe principale, sans aucun pipeline de matériaux Bevy.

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

/// Modèle à afficher. `None` : la passe ne dessine rien (et le triangle de
/// démonstration reprend sa place).
#[derive(Resource, Clone, Default, ExtractResource)]
#[extract_app(RenderApp)]
pub struct ShownModel(pub Option<Arc<ModelMesh>>);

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
    app.init_resource::<ShownModel>()
        .init_resource::<ModelCamera>()
        .add_plugins((
            ExtractResourcePlugin::<ShownModel>::default(),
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
    mesh: Option<GpuMesh>,
}

struct GpuMesh {
    source: Arc<ModelMesh>,
    vertices: Buffer,
    indices: Buffer,
    index_count: u32,
}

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
        mesh: None,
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
                buffers: vec![VertexBufferLayout {
                    array_stride: Vertex::SIZE as u64,
                    step_mode: VertexStepMode::Vertex,
                    attributes: vec![attribute(0, 0), attribute(1, 12), attribute(2, 24)],
                }],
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

fn prepare_model(
    mut commands: Commands,
    device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    mut pipelines: ResMut<SpecializedRenderPipelines<ModelPipeline>>,
    mut pipeline: ResMut<ModelPipeline>,
    shown: Res<ShownModel>,
    views: Query<(Entity, &ViewTarget, &Msaa, Option<&ModelView>)>,
) {
    // Maillage : téléversé quand le jeu en change, libéré quand il n'y en a plus.
    match &shown.0 {
        None => pipeline.mesh = None,
        Some(mesh)
            if pipeline
                .mesh
                .as_ref()
                .is_some_and(|gpu| Arc::ptr_eq(&gpu.source, mesh)) => {}
        Some(mesh) => {
            pipeline.mesh = Some(GpuMesh {
                source: mesh.clone(),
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
    }
    if pipeline.mesh.is_none() {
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
    let (Some(mesh), Some(bind_group)) = (&pipeline.mesh, &pipeline.bind_group) else {
        return;
    };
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
    pass.set_vertex_buffer(0, (*mesh.vertices).slice(..));
    pass.set_index_buffer((*mesh.indices).slice(..), IndexFormat::Uint32);
    pass.draw_indexed(0..mesh.index_count, 0, 0..1);
}
