// SPDX-License-Identifier: MIT
//! Test de rendu hors écran : dessine le triangle Slang dans une texture et
//! vérifie les pixels (forme, orientation, couleurs, uniform).
//!
//! Il passe par wgpu directement, sur le backend choisi par `WGPU_BACKEND`
//! (vulkan, dx12, metal, gl). Le SPIR-V (bureau) et le WGSL (navigateur) sont
//! testés tous les deux. Sans GPU disponible, le test est ignoré, sauf si
//! `PROMETHEE_GPU_TESTS=1` (la CI le définit) : il échoue alors.

use std::borrow::Cow;

mod common;

use client_shaders::{Stage, TRIANGLE, triangle};
use common::{SIZE, assert_upright_triangle, dump_ppm, is_black, pixel, require_gpu};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    backend: wgpu::Backend,
    name: String,
}

fn gpu() -> Option<Gpu> {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::from_env().unwrap_or_default();
    let instance = wgpu::Instance::new(descriptor);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::None,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .ok()?;
    let info = adapter.get_info();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("test triangle"),
        required_limits: adapter.limits(),
        ..Default::default()
    }))
    .ok()?;
    Some(Gpu {
        device,
        queue,
        backend: info.backend,
        name: info.name,
    })
}

#[derive(Clone, Copy, Debug)]
enum Source {
    SpirV,
    Wgsl,
}

/// Rend le triangle et renvoie les pixels RGBA8, ligne 0 en haut.
fn render(gpu: &Gpu, source: Source, tint: [f32; 4]) -> Vec<[u8; 4]> {
    let device = &gpu.device;
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("triangle.slang"),
        source: match source {
            Source::SpirV => wgpu::ShaderSource::SpirV(Cow::Owned(TRIANGLE.spirv_words())),
            Source::Wgsl => wgpu::ShaderSource::Wgsl(Cow::Borrowed(TRIANGLE.wgsl)),
        },
    });

    let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("triangle frame"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: triangle::frame::BINDING,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("triangle"),
        bind_group_layouts: &[Some(&bind_group_layout)],
        immediate_size: 0,
    });

    let vertex = TRIANGLE
        .entry_point(Stage::Vertex)
        .expect("point d'entrée vertex");
    let fragment = TRIANGLE
        .entry_point(Stage::Fragment)
        .expect("point d'entrée fragment");
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("triangle"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some(vertex.name),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some(fragment.name),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });

    let params = triangle::FrameParams { tint }.to_bytes();
    let uniform = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("triangle frame"),
        size: triangle::FrameParams::SIZE as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    gpu.queue.write_buffer(&uniform, 0, &params);
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("triangle frame"),
        layout: &bind_group_layout,
        entries: &[wgpu::BindGroupEntry {
            binding: triangle::frame::BINDING,
            resource: uniform.as_entire_binding(),
        }],
    });

    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("cible"),
        size: wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let bytes_per_row = SIZE * 4; // 256 : déjà aligné pour les copies.
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("relecture"),
        size: u64::from(bytes_per_row * SIZE),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("triangle"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(triangle::frame::GROUP, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(SIZE),
            },
        },
        texture.size(),
    );
    gpu.queue.submit([encoder.finish()]);

    let slice = readback.slice(..);
    slice.map_async(wgpu::MapMode::Read, |result| {
        result.expect("lecture du buffer")
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("attente du GPU");
    let data = slice.get_mapped_range().expect("lecture du buffer");
    let (pixels, _) = data.as_chunks::<4>();
    pixels.to_vec()
}

#[test]
fn slang_triangle_renders_upright_with_vertex_colors() {
    let Some(gpu) = gpu() else {
        assert!(
            !require_gpu(),
            "PROMETHEE_GPU_TESTS=1 mais aucun adaptateur graphique"
        );
        eprintln!("aucun adaptateur graphique : test de rendu ignoré");
        return;
    };
    eprintln!("rendu sur {:?} ({})", gpu.backend, gpu.name);

    for source in [Source::SpirV, Source::Wgsl] {
        let pixels = render(&gpu, source, [1.0, 1.0, 1.0, 1.0]);
        let context = format!("{source:?} sur {:?}", gpu.backend);
        dump_ppm(
            &pixels,
            &format!("triangle-wgpu-{:?}-{source:?}", gpu.backend).to_lowercase(),
        );

        assert_upright_triangle(&pixels, &context);

        // La teinte de l'uniform s'applique : noir partout avec une teinte nulle.
        let tinted = render(&gpu, source, [0.0, 0.0, 0.0, 1.0]);
        let tinted_top = pixel(&tinted, 32, 20);
        assert!(
            is_black(tinted_top),
            "{context} : teinte ignorée ({tinted_top:?})"
        );
    }
}
