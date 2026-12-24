// SPDX-License-Identifier: MIT
//! Première passe de rendu maison : le triangle Slang de démonstration.
//!
//! Elle s'insère dans le schedule `Core2d` de Bevy, juste après la passe
//! principale, et dessine avec le shader `triangle.slang`. Aucun pipeline de
//! matériaux de Bevy n'est utilisé : c'est le modèle des futures passes du
//! rendu Slang (pipeline spécialisé par vue, liaisons typées générées).

use bevy::core_pipeline::{Core2d, Core2dSystems};
use bevy::prelude::*;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_resource::{
    BindGroup, BindGroupEntry, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType,
    Buffer, BufferBindingType, BufferDescriptor, BufferUsages, CachedRenderPipelineId,
    ColorTargetState, ColorWrites, FragmentState, MultisampleState, PipelineCache,
    RenderPassDescriptor, RenderPipelineDescriptor, ShaderStages, SpecializedRenderPipeline,
    SpecializedRenderPipelines, TextureFormat, VertexState,
};
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::view::{Msaa, ViewTarget};
use bevy::render::{GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::Shader;
use client_shaders::{Stage, TRIANGLE, triangle};

use crate::model::ModelScene;

// Le pipeline n'a qu'un groupe de liaisons : il doit être le groupe 0 de Slang.
const _: () = assert!(triangle::frame::GROUP == 0);

/// Teinte appliquée au triangle (rgba linéaire). Modifiable depuis le jeu,
/// elle est copiée dans le monde de rendu à chaque frame.
#[derive(Resource, Clone, Copy, Debug, PartialEq, ExtractResource)]
#[extract_app(RenderApp)]
pub struct TriangleTint(pub [f32; 4]);

impl Default for TriangleTint {
    fn default() -> Self {
        Self([1.0, 1.0, 1.0, 1.0])
    }
}

/// Handle du shader `triangle.slang`, transmis au monde de rendu.
#[derive(Resource, Clone)]
struct TriangleShader(Handle<Shader>);

/// Ajoute la passe du triangle. Le handle vient de l'enregistrement des
/// shaders Slang par [`crate::PrometheeRenderPlugin`].
pub(crate) fn build(app: &mut App, shader: Handle<Shader>) {
    app.init_resource::<TriangleTint>()
        .add_plugins(ExtractResourcePlugin::<TriangleTint>::default());

    let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render_app
        .insert_resource(TriangleShader(shader))
        .allow_ambiguous_resource::<SpecializedRenderPipelines<TrianglePipeline>>()
        .init_gpu_resource::<SpecializedRenderPipelines<TrianglePipeline>>()
        .add_systems(
            RenderStartup,
            (init_triangle_pipeline, forget_triangle_views),
        )
        .add_systems(
            Render,
            prepare_triangle
                .in_set(RenderSystems::Prepare)
                .ambiguous_with_all(),
        )
        .add_systems(
            Core2d,
            draw_triangle
                .after(Core2dSystems::MainPass)
                .before(Core2dSystems::EarlyPostProcess),
        );
}

#[derive(Resource)]
struct TrianglePipeline {
    layout: BindGroupLayoutDescriptor,
    shader: Handle<Shader>,
    uniform: Buffer,
    bind_group: Option<BindGroup>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct TriangleKey {
    format: TextureFormat,
    samples: u32,
}

/// Pipeline spécialisé pour une vue (format et MSAA de sa cible).
#[derive(Component)]
struct TriangleView {
    pipeline: CachedRenderPipelineId,
    key: TriangleKey,
}

fn init_triangle_pipeline(
    mut commands: Commands,
    device: Res<RenderDevice>,
    shader: Res<TriangleShader>,
) {
    let layout = BindGroupLayoutDescriptor::new(
        "triangle_frame",
        &[BindGroupLayoutEntry {
            binding: triangle::frame::BINDING,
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
        label: Some("triangle_frame"),
        size: triangle::FrameParams::SIZE as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    commands.insert_resource(TrianglePipeline {
        layout,
        shader: shader.0.clone(),
        uniform,
        bind_group: None,
    });
}

/// Les identifiants de pipeline des vues ne valent que pour un périphérique :
/// après une reprise du rendu, chaque vue se re-spécialise.
fn forget_triangle_views(mut commands: Commands, views: Query<Entity, With<TriangleView>>) {
    for entity in &views {
        commands.entity(entity).remove::<TriangleView>();
    }
}

impl SpecializedRenderPipeline for TrianglePipeline {
    type Key = TriangleKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        let vertex = TRIANGLE
            .entry_point(Stage::Vertex)
            .expect("triangle.slang : point d'entrée vertex");
        let fragment = TRIANGLE
            .entry_point(Stage::Fragment)
            .expect("triangle.slang : point d'entrée fragment");
        RenderPipelineDescriptor {
            label: Some("triangle".into()),
            layout: vec![self.layout.clone()],
            vertex: VertexState {
                shader: self.shader.clone(),
                entry_point: Some(vertex.name.into()),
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
            multisample: MultisampleState {
                count: key.samples,
                ..default()
            },
            ..default()
        }
    }
}

/// Le triangle de démonstration laisse la place à un modèle ou une carte.
fn hidden(scene: &ModelScene) -> bool {
    !scene.instances.is_empty() || !scene.fixed.is_empty()
}

#[expect(clippy::too_many_arguments, reason = "système de préparation Bevy")]
fn prepare_triangle(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    mut pipelines: ResMut<SpecializedRenderPipelines<TrianglePipeline>>,
    mut pipeline: ResMut<TrianglePipeline>,
    tint: Res<TriangleTint>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    scene: Res<ModelScene>,
    views: Query<(Entity, &ViewTarget, &Msaa, Option<&TriangleView>)>,
) {
    if hidden(&scene) {
        return;
    }
    if pipeline.bind_group.is_none() {
        pipeline.bind_group = Some(device.create_bind_group(
            "triangle_frame",
            &pipeline_cache.get_bind_group_layout(&pipeline.layout),
            &[BindGroupEntry {
                binding: triangle::frame::BINDING,
                resource: pipeline.uniform.as_entire_binding(),
            }],
        ));
    }
    let params = triangle::FrameParams { tint: tint.0 };
    queue.write_buffer(&pipeline.uniform, 0, &params.to_bytes());

    for (entity, target, msaa, current) in &views {
        let key = TriangleKey {
            format: target.main_texture_format(),
            samples: msaa.samples(),
        };
        if current.is_none_or(|view| view.key != key) {
            let id = pipelines.specialize(&pipeline_cache, &*pipeline, key);
            commands
                .entity(entity)
                .insert(TriangleView { pipeline: id, key });
        }
    }
}

fn draw_triangle(
    view: ViewQuery<(&ViewTarget, &TriangleView)>,
    pipeline_cache: Res<PipelineCache>,
    pipeline: Res<TrianglePipeline>,
    scene: Res<ModelScene>,
    mut ctx: RenderContext,
) {
    if hidden(&scene) {
        return;
    }
    let (target, triangle_view) = view.into_inner();
    let Some(bind_group) = &pipeline.bind_group else {
        return;
    };
    let Some(render_pipeline) = pipeline_cache.get_render_pipeline(triangle_view.pipeline) else {
        // Pipeline encore en compilation : on dessine à la frame suivante.
        return;
    };

    let color_attachments = [Some(target.get_color_attachment())];
    let mut pass = ctx
        .command_encoder()
        .begin_render_pass(&RenderPassDescriptor {
            label: Some("triangle"),
            color_attachments: &color_attachments,
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    pass.set_pipeline(render_pipeline);
    pass.set_bind_group(triangle::frame::GROUP, bind_group, &[]);
    pass.draw(0..3, 0..1);
}
