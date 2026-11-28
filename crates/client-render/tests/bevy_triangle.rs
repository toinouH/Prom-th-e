// SPDX-License-Identifier: MIT
//! Test de la passe Bevy du triangle, sans fenêtre : la caméra 2D rend dans
//! une image, Bevy en fait une capture, et on vérifie les pixels.
//!
//! Il couvre ce que le test wgpu seul ne voit pas : l'enregistrement des
//! shaders comme assets, la spécialisation du pipeline par vue, l'ordre par
//! rapport à la passe principale de `Core2d` (effacement) et la résolution
//! MSAA. Même règle de saut que l'autre test (`PROMETHEE_GPU_TESTS`).

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::render::RenderPlugin;
use bevy::render::render_resource::{TextureFormat, TextureUsages};
use bevy::render::settings::{Backends, WgpuSettings};
use bevy::render::view::window::screenshot::{Screenshot, ScreenshotCaptured};
use bevy::winit::WinitPlugin;
use client_render::PrometheeRenderPlugin;
use common::{SIZE, assert_upright_triangle, dump_ppm, require_gpu};

/// Frames rendues avant la capture, le temps que tout soit prêt.
const WARMUP_FRAMES: u32 = 5;
/// Délai maximum pour obtenir la capture. La relecture GPU est asynchrone :
/// sur un GPU lent ou virtuel, elle peut prendre bien plus d'une frame.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(60);
/// Pause entre deux frames une fois la capture demandée, pour laisser le GPU
/// terminer la copie au lieu d'enchaîner les frames à vide.
const CAPTURE_POLL: Duration = Duration::from_millis(10);

#[derive(Resource)]
struct Target(Handle<Image>);

#[derive(Resource, Clone, Default)]
struct Captured(Arc<Mutex<Option<Image>>>);

#[test]
fn bevy_pass_draws_the_slang_triangle() {
    if !common::adapter_available() {
        assert!(
            !require_gpu(),
            "PROMETHEE_GPU_TESTS=1 mais aucun adaptateur graphique"
        );
        eprintln!("aucun adaptateur graphique : test Bevy ignoré");
        return;
    }

    let captured = Captured::default();
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .build()
            // Pas de fenêtre ni de boucle d'événements : la vue rend dans une image.
            .disable::<WinitPlugin>()
            .set(WindowPlugin {
                primary_window: None,
                exit_condition: bevy::window::ExitCondition::DontExit,
                ..default()
            })
            .set(RenderPlugin {
                render_creation: WgpuSettings {
                    backends: Some(Backends::from_env().unwrap_or_default()),
                    ..default()
                }
                .into(),
                // Pipelines prêts dès la première frame : pas d'attente aléatoire.
                synchronous_pipeline_compilation: true,
                ..default()
            }),
    )
    .add_plugins(PrometheeRenderPlugin)
    .insert_resource(ClearColor(Color::BLACK))
    .insert_resource(captured.clone())
    .add_systems(Startup, setup);
    // `App::run` le fait avant la première frame ; on pilote la boucle à la main.
    app.finish();
    app.cleanup();

    let started = Instant::now();
    let mut frame = 0;
    while captured.0.lock().expect("verrou").is_none() {
        assert!(
            started.elapsed() < CAPTURE_TIMEOUT,
            "aucune capture après {CAPTURE_TIMEOUT:?} ({frame} frames)"
        );
        if frame > WARMUP_FRAMES {
            std::thread::sleep(CAPTURE_POLL);
        }
        if frame == WARMUP_FRAMES {
            let handle = app.world().resource::<Target>().0.clone();
            let sink = captured.clone();
            app.world_mut().spawn(Screenshot::image(handle)).observe(
                move |event: On<ScreenshotCaptured>| {
                    *sink.0.lock().expect("verrou") = Some(event.image.clone());
                },
            );
        }
        app.update();
        frame += 1;
    }

    let image = captured.0.lock().expect("verrou").take().expect("capture");
    let data = image.data.expect("pixels de la capture");
    let (pixels, _) = data.as_chunks::<4>();
    assert_eq!(pixels.len(), (SIZE * SIZE) as usize, "taille de la capture");
    dump_ppm(pixels, "triangle-bevy");
    assert_upright_triangle(pixels, "passe Bevy");
}

fn setup(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    // sRGB comme une fenêtre : en `Rgba8Unorm`, Bevy ajouterait un format de
    // vue sRGB, que le backend OpenGL de wgpu ne gère pas (VIEW_FORMATS).
    let mut image = Image::new_target_texture(SIZE, SIZE, TextureFormat::Rgba8UnormSrgb, None);
    // La capture copie la texture : elle doit pouvoir servir de source.
    image.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    let handle = images.add(image);
    commands.spawn((Camera2d, RenderTarget::from(handle.clone())));
    commands.insert_resource(Target(handle));
}
