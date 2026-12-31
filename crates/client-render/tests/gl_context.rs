// SPDX-License-Identifier: MIT
//! OpenGL : un fil garde le contexte (third_party/wgpu-hal), un autre en a
//! besoin en même temps. Aucun ne doit rester bloqué.
#![cfg(any(windows, target_os = "linux"))]

use wgpu::hal::gles;

#[test]
fn a_kept_context_is_lent_to_other_threads() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::GL,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let options = wgpu::RequestAdapterOptions::default();
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&options)) else {
        eprintln!("pas d'OpenGL ici : essai sauté");
        return;
    };
    let descriptor = wgpu::DeviceDescriptor {
        required_limits: adapter.limits(),
        ..Default::default()
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&descriptor)).unwrap();
    let buffer = |size| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::VERTEX,
            mapped_at_creation: false,
        })
    };

    let target = buffer(256);
    let frame = || {
        for _ in 0..20 {
            queue.write_buffer(&target, 0, &[7; 256]);
        }
        queue.submit([]);
    };
    gles::context_stats();
    frame();
    let (_, alone, _) = gles::context_stats();
    gles::keep_current(true);
    frame();
    gles::keep_current(false);
    let (locks, kept, _) = gles::context_stats();
    assert!(
        locks > 20 && kept <= 3,
        "{locks} prises, {kept} changements"
    );
    assert!(alone > kept * 5, "{alone} contre {kept}");

    std::thread::scope(|scope| {
        let other = scope.spawn(|| {
            for size in 1..300 {
                drop(buffer(size * 4));
            }
        });
        for _ in 0..100 {
            gles::keep_current(true);
            frame();
            gles::keep_current(false);
        }
        other.join().unwrap();
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
}
