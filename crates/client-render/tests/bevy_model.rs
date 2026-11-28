// SPDX-License-Identifier: MIT
//! Test de la passe des modèles : le mannequin de test (CC0) est affiché de
//! face dans une image, sans fenêtre, et on vérifie sa silhouette.
//!
//! Il couvre le chargement du `.glb` en pose de référence, le tampon de
//! sommets, la projection, la profondeur, l'élimination des faces arrière
//! et l'effacement du triangle de démonstration quand un modèle est affiché.
//! Même règle de saut que les autres tests (`PROMETHEE_GPU_TESTS`).

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bevy::camera::RenderTarget;
use bevy::math::Vec3;
use bevy::prelude::*;
use bevy::render::RenderPlugin;
use bevy::render::render_resource::{TextureFormat, TextureUsages};
use bevy::render::settings::{Backends, WgpuSettings};
use bevy::render::view::window::screenshot::{Screenshot, ScreenshotCaptured};
use bevy::winit::WinitPlugin;
use client_assets::model::load_glb;
use client_render::{ModelCamera, PrometheeRenderPlugin, ShownModel};
use common::{SIZE, dump_ppm, is_black, pixel, require_gpu};

const WARMUP_FRAMES: u32 = 5;
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(60);
const CAPTURE_POLL: Duration = Duration::from_millis(10);

#[derive(Resource)]
struct Target(Handle<Image>);

#[derive(Resource, Clone, Default)]
struct Captured(Arc<Mutex<Option<Image>>>);

#[test]
fn bevy_pass_draws_the_test_mannequin() {
    if !common::adapter_available() {
        assert!(
            !require_gpu(),
            "PROMETHEE_GPU_TESTS=1 mais aucun adaptateur graphique"
        );
        eprintln!("aucun adaptateur graphique : test du modèle ignoré");
        return;
    }

    let glb = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/test/mannequin/mannequin.glb"
    ))
    .expect("mannequin de test");
    let mesh = load_glb(&glb).expect("mannequin lisible");
    let (center, radius) = mesh.bounding_sphere();
    // De face : le mannequin regarde vers +Z (convention glTF).
    let camera = ModelCamera::framing(Vec3::from(center), radius, Vec3::Z);

    let captured = Captured::default();
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .build()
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
                synchronous_pipeline_compilation: true,
                ..default()
            }),
    )
    .add_plugins(PrometheeRenderPlugin)
    .insert_resource(ClearColor(Color::BLACK))
    .insert_resource(ShownModel(Some(Arc::new(mesh))))
    .insert_resource(camera)
    .insert_resource(captured.clone())
    .add_systems(Startup, setup);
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
    dump_ppm(pixels, "mannequin-bevy");
    assert_standing_figure(pixels);
}

/// Silhouette d'un personnage debout, centré, éclairé, sur fond noir, sans
/// le triangle de démonstration.
fn assert_standing_figure(pixels: &[[u8; 4]]) {
    let filled = |x: u32, y: u32| !is_black(pixel(pixels, x, y));
    let middle = SIZE / 2;
    // Hauteur et largeur occupées par la silhouette.
    let rows: Vec<u32> = (0..SIZE)
        .filter(|&y| (0..SIZE).any(|x| filled(x, y)))
        .collect();
    let columns: Vec<u32> = (0..SIZE)
        .filter(|&x| (0..SIZE).any(|y| filled(x, y)))
        .collect();
    let (Some(top), Some(bottom)) = (rows.first(), rows.last()) else {
        panic!("image vide : le modèle n'est pas dessiné");
    };
    let (left, right) = (columns[0], columns[columns.len() - 1]);
    let height = bottom - top + 1;
    let width = right - left + 1;
    eprintln!(
        "silhouette : {width}×{height} px, lignes {top}..={bottom}, colonnes {left}..={right}"
    );

    assert!(
        height > SIZE / 2,
        "silhouette trop petite ({height} px de haut)"
    );
    assert!(width < height, "silhouette couchée ({width}×{height})");
    // Centrée par le cadrage sur la sphère englobante.
    assert!(
        (left + right).abs_diff(SIZE - 1) <= 6,
        "silhouette décentrée ({left}..={right})"
    );
    // Le torse est dessiné et éclairé (lumière venant de la caméra).
    let chest = pixel(pixels, middle, top + height / 3);
    assert!(
        chest[..3].iter().any(|&c| c > 60),
        "torse sombre ou absent : {chest:?}"
    );
    // Le triangle de démonstration est masqué : son sommet rouge serait en (32, 20)
    // avec un rouge pur, bien plus saturé que l'éclairage du mannequin.
    for rgba in pixels {
        assert!(
            !(rgba[0] > 200 && rgba[1] < 30 && rgba[2] < 30),
            "pixel rouge pur : le triangle est encore dessiné"
        );
    }
}

fn setup(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    let mut image = Image::new_target_texture(SIZE, SIZE, TextureFormat::Rgba8UnormSrgb, None);
    image.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    let handle = images.add(image);
    commands.spawn((Camera2d, RenderTarget::from(handle.clone())));
    commands.insert_resource(Target(handle));
}
