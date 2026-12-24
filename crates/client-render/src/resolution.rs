// SPDX-License-Identifier: MIT
//! Résolution de rendu et anticrénelage.
//!
//! Le nombre de pixels est ce qui coûte le plus à une petite puce graphique :
//! le jeu peut être dessiné plus petit que la fenêtre, puis agrandi. Ce qui
//! est dessiné après (interface) garde la résolution de la fenêtre.

use bevy::prelude::*;
use bevy::render::RenderApp;
use bevy::render::extract_resource::ExtractResource;
use bevy::render::render_resource::{
    BindGroup, BindGroupEntry, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingResource,
    BindingType, CachedRenderPipelineId, ColorTargetState, ColorWrites, Extent3d, FilterMode,
    FragmentState, MultisampleState, PipelineCache, RenderPassColorAttachment,
    RenderPassDescriptor, RenderPipelineDescriptor, SamplerBindingType, SamplerDescriptor,
    ShaderStages, TextureDescriptor, TextureDimension, TextureFormat, TextureSampleType,
    TextureUsages, TextureView, TextureViewDescriptor, TextureViewDimension, VertexState,
};
use bevy::render::renderer::{RenderContext, RenderDevice};
use bevy::render::view::{Msaa, ViewTarget};
use bevy::shader::Shader;
use client_shaders::{Stage, UPSCALE, upscale};
use wgpu::{LoadOp, Operations, StoreOp};

/// Plus petite fraction acceptée.
pub const MIN_SCALE: f32 = 0.25;

/// Résolution de rendu, et lissage des bords.
#[derive(Resource, Clone, Copy, Debug, PartialEq, ExtractResource)]
#[extract_app(RenderApp)]
pub struct Resolution {
    /// Fraction de la largeur et de la hauteur de la fenêtre (1 : pleine).
    pub scale: f32,
    /// Quatre échantillons par pixel (MSAA) au lieu d'un.
    pub antialiasing: bool,
}

impl Default for Resolution {
    fn default() -> Self {
        Self {
            scale: 1.0,
            antialiasing: true,
        }
    }
}

impl Resolution {
    fn clean_scale(&self) -> f32 {
        if self.scale.is_finite() {
            self.scale.clamp(MIN_SCALE, 1.0)
        } else {
            1.0
        }
    }

    /// Taille du rendu, ou `None` s'il va droit dans la fenêtre.
    pub fn scaled(&self, full: Extent3d) -> Option<Extent3d> {
        let shrink = |side: u32| ((side as f32 * self.clean_scale()).round() as u32).max(1);
        let size = Extent3d {
            width: shrink(full.width),
            height: shrink(full.height),
            ..full
        };
        (size != full).then_some(size)
    }

    fn samples(&self) -> u32 {
        if self.antialiasing { 4 } else { 1 }
    }
}

/// La cible de Bevy n'est lissée que si le jeu y est dessiné directement :
/// une image agrandie n'a rien à y gagner.
pub(crate) fn apply_antialiasing(resolution: Res<Resolution>, mut cameras: Query<&mut Msaa>) {
    let wanted = if resolution.antialiasing && resolution.clean_scale() == 1.0 {
        Msaa::Sample4
    } else {
        Msaa::Off
    };
    for mut msaa in &mut cameras {
        msaa.set_if_neq(wanted);
    }
}

/// Cible réduite d'une vue, et de quoi l'agrandir.
pub(crate) struct Reduced {
    pub size: Extent3d,
    pub samples: u32,
    color: TextureView,
    multisampled: Option<TextureView>,
    bind_group: BindGroup,
    pipeline: CachedRenderPipelineId,
}

impl Reduced {
    /// `target_samples` : échantillons de la cible de Bevy.
    pub fn new(
        device: &RenderDevice,
        cache: &PipelineCache,
        shader: Handle<Shader>,
        resolution: &Resolution,
        size: Extent3d,
        format: TextureFormat,
        target_samples: u32,
    ) -> Self {
        let samples = resolution.samples();
        let texture = |label, sample_count, usage| {
            device
                .create_texture(&TextureDescriptor {
                    label: Some(label),
                    size,
                    mip_level_count: 1,
                    sample_count,
                    dimension: TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
                .create_view(&TextureViewDescriptor::default())
        };
        let attachment = TextureUsages::RENDER_ATTACHMENT;
        let color = texture(
            "reduced_color",
            1,
            attachment | TextureUsages::TEXTURE_BINDING,
        );
        let multisampled =
            (samples > 1).then(|| texture("reduced_multisampled", samples, attachment));
        let entry = |binding, ty| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let layout = BindGroupLayoutDescriptor::new(
            "upscale",
            &[
                entry(
                    upscale::small_image::BINDING,
                    BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    upscale::small_sampler::BINDING,
                    BindingType::Sampler(SamplerBindingType::Filtering),
                ),
            ],
        );
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("upscale"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        });
        let bind_group = device.create_bind_group(
            "upscale",
            &cache.get_bind_group_layout(&layout),
            &[
                BindGroupEntry {
                    binding: upscale::small_image::BINDING,
                    resource: BindingResource::TextureView(&color),
                },
                BindGroupEntry {
                    binding: upscale::small_sampler::BINDING,
                    resource: BindingResource::Sampler(&sampler),
                },
            ],
        );
        let entry_point = |stage| {
            let entry = UPSCALE.entry_point(stage).expect("upscale.slang");
            Some(entry.name.into())
        };
        let pipeline = cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("upscale".into()),
            layout: vec![layout],
            vertex: VertexState {
                shader: shader.clone(),
                entry_point: entry_point(Stage::Vertex),
                ..default()
            },
            fragment: Some(FragmentState {
                shader,
                entry_point: entry_point(Stage::Fragment),
                targets: vec![Some(ColorTargetState {
                    format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            multisample: MultisampleState {
                count: target_samples,
                ..default()
            },
            ..default()
        });
        Self {
            size,
            samples,
            color,
            multisampled,
            bind_group,
            pipeline,
        }
    }

    /// Vrai quand l'agrandissement peut être dessiné.
    pub fn ready(&self, cache: &PipelineCache) -> bool {
        cache.get_render_pipeline(self.pipeline).is_some()
    }

    /// Où dessiner le jeu, vidé à la couleur de fond.
    pub fn attachment(&self, background: Color) -> RenderPassColorAttachment<'_> {
        let [r, g, b, a] = background.to_linear().to_f32_array().map(f64::from);
        RenderPassColorAttachment {
            view: self.multisampled.as_ref().unwrap_or(&self.color),
            depth_slice: None,
            resolve_target: self.multisampled.as_ref().map(|_| &*self.color),
            ops: Operations {
                load: LoadOp::Clear(wgpu::Color { r, g, b, a }),
                store: if self.multisampled.is_some() {
                    StoreOp::Discard
                } else {
                    StoreOp::Store
                },
            },
        }
    }

    /// Agrandit l'image dans la cible de Bevy.
    pub fn upscale(&self, ctx: &mut RenderContext, cache: &PipelineCache, target: &ViewTarget) {
        let Some(pipeline) = cache.get_render_pipeline(self.pipeline) else {
            return;
        };
        let color_attachments = [Some(target.get_color_attachment())];
        let mut pass = ctx
            .command_encoder()
            .begin_render_pass(&RenderPassDescriptor {
                label: Some("upscale"),
                color_attachments: &color_attachments,
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(upscale::small_image::GROUP, &self.bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(scale: f32) -> Option<(u32, u32)> {
        let full = Extent3d {
            width: 1366,
            height: 768,
            depth_or_array_layers: 1,
        };
        Resolution {
            scale,
            ..Resolution::default()
        }
        .scaled(full)
        .map(|size| (size.width, size.height))
    }

    #[test]
    fn full_scale_draws_straight_into_the_window() {
        assert_eq!(at(1.0), None);
        assert_eq!(at(3.0), None);
        assert_eq!(at(f32::NAN), None);
    }

    #[test]
    fn scale_is_rounded_and_bounded() {
        assert_eq!(at(0.5), Some((683, 384)));
        assert_eq!(at(0.0), Some((342, 192)));
    }
}
