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
use bevy::math::{Mat4, Quat, Vec3};
use bevy::prelude::*;
use bevy::render::RenderPlugin;
use bevy::render::render_resource::{TextureFormat, TextureUsages, WgpuFeatures};
use bevy::render::settings::{Backends, WgpuSettings};
use bevy::render::view::window::screenshot::{Screenshot, ScreenshotCaptured};
use bevy::winit::WinitPlugin;
use client_assets::model::{MeshPart, ModelMesh, Vertex, load_glb};
use client_assets::texture::{Format, TextureData, testing::solid_dds};
use client_render::lamps::SIDE;
use client_render::{
    LampFrame, LampMaps, LampShadows, Lighting, LightingLevel, MapLight, ModelCamera,
    ModelInstance, ModelScene, PartMaterial, PrometheeRenderPlugin, Reflections, Resolution,
    ShadowQuality, Shown, SkyGrid, SkyProbes, Sun,
};
use common::{SIZE, dump_ppm, is_black, pixel, require_gpu};

const WARMUP_FRAMES: u32 = 8;
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(60);
const CAPTURE_POLL: Duration = Duration::from_millis(10);

#[derive(Resource)]
struct Target(Handle<Image>);

#[derive(Resource, Clone, Default)]
struct Captured(Arc<Mutex<Option<Image>>>);

fn mannequin() -> ModelMesh {
    let glb = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/test/mannequin/mannequin.glb"
    ))
    .expect("mannequin de test");
    load_glb(&glb).expect("mannequin lisible")
}

/// Rend la scène dans une image, sans fenêtre ; `None` sans adaptateur.
fn render(scene: ModelScene, camera: ModelCamera, dump: &str) -> Option<Vec<[u8; 4]>> {
    render_without(scene, camera, dump, WgpuFeatures::empty())
}

/// Comme [`render`], avec des fonctions du GPU désactivées.
fn render_without(
    scene: ModelScene,
    camera: ModelCamera,
    dump: &str,
    disabled: WgpuFeatures,
) -> Option<Vec<[u8; 4]>> {
    render_with(scene, camera, dump, disabled, Lighting::default())
}

/// Comme [`render_without`], avec des réglages d'éclairage.
fn render_with(
    scene: ModelScene,
    camera: ModelCamera,
    dump: &str,
    disabled: WgpuFeatures,
    lighting: Lighting,
) -> Option<Vec<[u8; 4]>> {
    render_after(None, scene, camera, dump, disabled, lighting)
}

/// Comme [`render_with`], mais les premières images montrent `before` (scène
/// et caméra) : ce qui est gardé d'une image à l'autre doit suivre.
fn render_after(
    before: Option<(ModelScene, ModelCamera)>,
    scene: ModelScene,
    camera: ModelCamera,
    dump: &str,
    disabled: WgpuFeatures,
    lighting: Lighting,
) -> Option<Vec<[u8; 4]>> {
    let resolution = Resolution::default();
    render_at(resolution, before, scene, camera, dump, disabled, lighting)
}

/// Comme [`render_after`], à une autre résolution de rendu.
fn render_at(
    resolution: Resolution,
    before: Option<(ModelScene, ModelCamera)>,
    scene: ModelScene,
    camera: ModelCamera,
    dump: &str,
    disabled: WgpuFeatures,
    lighting: Lighting,
) -> Option<Vec<[u8; 4]>> {
    let settings = (lighting, resolution);
    render_switching(settings, None, before, scene, camera, dump, disabled)
}

/// Comme [`render_at`], en passant aux réglages `later` en cours de route.
fn render_switching(
    (lighting, resolution): (Lighting, Resolution),
    mut later: Option<(Lighting, Resolution)>,
    before: Option<(ModelScene, ModelCamera)>,
    scene: ModelScene,
    camera: ModelCamera,
    dump: &str,
    disabled: WgpuFeatures,
) -> Option<Vec<[u8; 4]>> {
    // Un rendu à la fois dans ce processus : llvmpipe (Mesa 26) plante
    // parfois quand plusieurs applications Bevy rendent en même temps.
    static RENDER_LOCK: Mutex<()> = Mutex::new(());
    let _guard = RENDER_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !common::adapter_available() {
        assert!(
            !require_gpu(),
            "PROMETHEE_GPU_TESTS=1 mais aucun adaptateur graphique"
        );
        eprintln!("aucun adaptateur graphique : test du modèle ignoré");
        return None;
    }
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
                    disabled_features: Some(disabled),
                    ..default()
                }
                .into(),
                synchronous_pipeline_compilation: true,
                ..default()
            }),
    )
    .add_plugins(PrometheeRenderPlugin)
    .insert_resource(ClearColor(Color::BLACK))
    .insert_resource(lighting)
    .insert_resource(resolution)
    .insert_resource(half_open_sky())
    .insert_resource(half_blocked_lamps(&scene.lights))
    .insert_resource(captured.clone())
    .add_systems(Startup, setup);
    let mut wanted = Some((scene, camera));
    if let Some((scene, camera)) = before {
        app.insert_resource(scene).insert_resource(camera);
    } else if let Some((scene, camera)) = wanted.take() {
        app.insert_resource(scene).insert_resource(camera);
    }
    app.finish();
    app.cleanup();

    let started = Instant::now();
    let mut frame = 0;
    while captured.0.lock().expect("verrou").is_none() {
        assert!(
            started.elapsed() < CAPTURE_TIMEOUT,
            "aucune capture après {CAPTURE_TIMEOUT:?} ({frame} frames)"
        );
        if frame == WARMUP_FRAMES / 2
            && let Some((lighting, resolution)) = later.take()
        {
            app.insert_resource(lighting).insert_resource(resolution);
        }
        if frame == WARMUP_FRAMES / 2
            && let Some((scene, camera)) = wanted.take()
        {
            app.insert_resource(scene).insert_resource(camera);
        }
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
    dump_ppm(pixels, dump);
    Some(pixels.to_vec())
}

#[test]
fn bevy_pass_draws_the_test_mannequin() {
    let mesh = mannequin();
    let (center, radius) = mesh.bounding_sphere();
    // De face : le mannequin regarde vers +Z (convention glTF).
    let camera = ModelCamera::framing(Vec3::from(center), radius, Vec3::Z);
    if let Some(pixels) = render(ModelScene::single(Arc::new(mesh)), camera, "mannequin-bevy") {
        assert_standing_figure(&pixels);
    }
}

/// Gauche, haut, droite et bas de ce qui est éclairé.
fn outline(pixels: &[[u8; 4]]) -> [u32; 4] {
    let lit = (0..SIZE * SIZE).filter(|i| pixels[*i as usize][..3].iter().any(|c| *c > 60));
    let mut bounds = [SIZE, SIZE, 0, 0];
    for i in lit {
        let (x, y) = (i % SIZE, i / SIZE);
        bounds = [
            bounds[0].min(x),
            bounds[1].min(y),
            bounds[2].max(x),
            bounds[3].max(y),
        ];
    }
    assert!(bounds[0] < bounds[2], "image noire");
    bounds
}

/// Rendu réduit puis agrandi, avec et sans lissage : la même image, à
/// l'endroit, aux bords près.
#[test]
fn bevy_pass_upscales_a_smaller_image() {
    let mesh = Arc::new(mannequin());
    let (center, radius) = mesh.bounding_sphere();
    // Décalé vers le haut à gauche : une image retournée se verrait.
    let shift = Mat4::from_translation(Vec3::new(-0.4, 0.3, 0.0) * radius);
    let scene = || ModelScene {
        instances: vec![ModelInstance::new(mesh.clone(), shift)],
        ..ModelScene::default()
    };
    let camera = || ModelCamera::framing(Vec3::from(center), radius * 1.6, Vec3::Z);
    let Some(full) = render(scene(), camera(), "pleine-taille") else {
        return;
    };
    for antialiasing in [false, true] {
        let resolution = Resolution {
            scale: 0.5,
            antialiasing,
        };
        let dump = format!("agrandi-lissage-{antialiasing}");
        let none = WgpuFeatures::empty();
        let light = Lighting::default();
        let small = render_at(resolution, None, scene(), camera(), &dump, none, light)
            .expect("adaptateur présent");
        assert_ne!(full, small, "rendu non réduit ?");
        // Même silhouette, à deux pixels de la cible près (un petit pixel).
        for (a, b) in outline(&full).into_iter().zip(outline(&small)) {
            assert!(
                a.abs_diff(b) <= 2,
                "lissage {antialiasing} : {:?} au lieu de {:?}",
                outline(&small),
                outline(&full)
            );
        }
    }
}

/// Deux instances du même maillage, côte à côte : deux silhouettes séparées.
#[test]
fn bevy_pass_draws_instances_side_by_side() {
    let mesh = Arc::new(mannequin());
    let (center, radius) = mesh.bounding_sphere();
    let offset = radius * 0.9;
    let scene = ModelScene {
        instances: [-offset, offset]
            .into_iter()
            .map(|x| {
                ModelInstance::new(mesh.clone(), Mat4::from_translation(Vec3::new(x, 0.0, 0.0)))
            })
            .collect(),
        ..ModelScene::default()
    };
    let camera = ModelCamera::framing(Vec3::from(center), radius * 2.0, Vec3::Z);
    let Some(pixels) = render(scene, camera, "mannequins-instances") else {
        return;
    };
    // Sur la ligne de la taille, deux zones dessinées séparées par du fond.
    let row = SIZE * 55 / 100;
    let filled: Vec<bool> = (0..SIZE)
        .map(|x| !is_black(pixel(&pixels, x, row)))
        .collect();
    let runs = filled.windows(2).filter(|w| !w[0] && w[1]).count() + usize::from(filled[0]);
    assert_eq!(runs, 2, "silhouettes sur la ligne {row} : {filled:?}");
    let left = filled[..(SIZE / 2) as usize].iter().filter(|f| **f).count();
    let right = filled[(SIZE / 2) as usize..].iter().filter(|f| **f).count();
    assert!(
        left > 0 && right > 0,
        "une instance de chaque côté ({left} / {right})"
    );
}

/// Carré de 1 m de côté, face à +Z, UV de 0 à 1, sommets blancs.
fn textured_quad() -> ModelMesh {
    let corners = [[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]];
    ModelMesh {
        rig: None,
        armature: None,
        screens: Vec::new(),
        vertices: corners
            .iter()
            .map(|&[x, y]| Vertex {
                position: [x, y, 0.0],
                normal: [0.0, 0.0, 1.0],
                color: [1.0; 3],
                uv: [x + 0.5, 0.5 - y],
                weight: 1.0,
                uv1: [0.0; 2],
                tangent: [0; 4],
            })
            .collect(),
        indices: vec![0, 1, 2, 0, 2, 3],
        parts: vec![MeshPart {
            first_index: 0,
            index_count: 6,
        }],
        bounds: [[-0.5, -0.5, 0.0], [0.5, 0.5, 0.0]],
    }
}

/// Trois carrés animés du même maillage, dont le haut suit deux segments à
/// parts égales : aucun ne bouge, un seul monte d'un mètre, les deux montent.
/// Chaque instance lit sa pose, et les poids se mêlent.
#[test]
fn bevy_pass_bends_posed_characters() {
    use client_assets::rig::{Rig, SEGMENTS, pack};
    let mut mesh = textured_quad();
    mesh.rig = Some(Rig {
        pivots: [Vec3::ZERO; SEGMENTS],
        skeleton: None,
    });
    for vertex in &mut mesh.vertices {
        vertex.uv1 = if vertex.position[1] > 0.0 {
            pack([(2, 0.5), (600, 0.5)])
        } else {
            pack([(0, 1.0)])
        };
    }
    let mesh = Arc::new(mesh);
    let raised: [&[usize]; 3] = [&[], &[2], &[2, 600]];
    let instances = raised.iter().enumerate().map(|(i, raised)| {
        let mut pose = [Mat4::IDENTITY; 601];
        for segment in *raised {
            pose[*segment] = Mat4::from_translation(Vec3::Y);
        }
        let place = Mat4::from_translation(Vec3::new(i as f32 * 1.4 - 1.4, -0.5, 0.0));
        ModelInstance {
            shown: Shown::Everywhere,
            pose: Some(Arc::new(pose)),
            ..ModelInstance::new(mesh.clone(), place)
        }
    });
    // Bien plus de personnages que ces trois-là, derrière la caméra : la
    // texture des poses grandit, et chacun garde la sienne.
    let crowd = (0..70).map(|_| ModelInstance {
        shown: Shown::Everywhere,
        pose: Some(Arc::from([Mat4::from_translation(Vec3::Y * 9.0); 601])),
        ..ModelInstance::new(mesh.clone(), Mat4::from_translation(Vec3::Z * 50.0))
    });
    let scene = ModelScene {
        instances: crowd.chain(instances).collect(),
        ..ModelScene::default()
    };
    let camera = ModelCamera {
        eye: Vec3::new(0.0, 0.0, 6.0),
        target: Vec3::ZERO,
        ..ModelCamera::default()
    };
    let Some(pixels) = render(scene, camera, "poses") else {
        return;
    };
    let half = 6.0 * 20f32.to_radians().tan();
    let place = |v: f32| ((v / half * 0.5 + 0.5) * SIZE as f32) as u32;
    let background = pixel(&pixels, 2, 2);
    // Hauteur atteinte par chaque carré : 0, 0,5 puis 1 m.
    for (i, top) in [0.0f32, 0.5, 1.0].into_iter().enumerate() {
        let column = place(i as f32 * 1.4 - 1.4);
        let filled = |y: f32| pixel(&pixels, column, place(-y)) != background;
        assert!(filled(top - 0.15), "carré {i} : trop bas");
        assert!(!filled(top + 0.15), "carré {i} : trop haut");
    }
}

/// Trois carrés du même maillage, chacun avec sa texture : rouge et bleu
/// (BC1, même tableau), vert (RGBA8, autre tableau), et un quatrième sans
/// texture, en couleur unie. Couvre les tableaux par catégorie, la couche
/// par instance, et la décompression si le GPU n'a pas les formats BC.
#[test]
fn bevy_pass_draws_textures_per_instance() {
    textures_per_instance(WgpuFeatures::empty(), "textures-instances");
}

/// Même scène sur un GPU privé des formats BC : textures décompressées.
#[test]
fn bevy_pass_decompresses_textures_without_bc_support() {
    textures_per_instance(
        WgpuFeatures::TEXTURE_COMPRESSION_BC,
        "textures-instances-sans-bc",
    );
}

fn textures_per_instance(disabled: WgpuFeatures, dump: &str) {
    let texture = |format, rgb| {
        Some(Arc::new(
            TextureData::from_dds(&solid_dds(format, 16, rgb)).expect("DDS de test"),
        ))
    };
    let materials = [
        (texture(Format::Bc1Srgb, [255, 0, 0]), [1.0; 3]),
        (texture(Format::Bc1Srgb, [0, 0, 255]), [1.0; 3]),
        (texture(Format::Rgba8Srgb, [0, 255, 0]), [1.0; 3]),
        (None, [1.0, 1.0, 0.0]),
    ];
    let mesh = Arc::new(textured_quad());
    let scene = ModelScene {
        instances: materials
            .into_iter()
            .enumerate()
            .map(|(i, (base_color, color))| ModelInstance {
                shown: Shown::Everywhere,
                pose: None,
                mesh: mesh.clone(),
                transform: Mat4::from_translation(Vec3::new(i as f32 * 1.2 - 1.8, 0.0, 0.0)),
                materials: Some(Arc::from([PartMaterial {
                    color,
                    base_color,
                    cutout: false,
                    second_color: None,
                    hidden: false,
                    overlay: false,
                    translucent: None,
                    additive: false,
                    occlusion: None,
                    occlusion_uv1: false,
                    normals: None,
                    surface: None,
                }])),
            })
            .collect(),
        ..ModelScene::default()
    };
    let camera = ModelCamera {
        eye: Vec3::new(0.0, 0.0, 6.0),
        target: Vec3::ZERO,
        ..ModelCamera::default()
    };
    let Some(pixels) = render_without(scene, camera, dump, disabled) else {
        return;
    };
    // Couleur dominante au centre de chaque carré.
    let row = SIZE / 2;
    let centers: Vec<[u8; 4]> = (0..4)
        .map(|i| {
            // Demi-largeur visible à 6 m avec 40° de champ : 6 × tan 20°.
            let half = 6.0 * 20f32.to_radians().tan();
            let x = (i as f32 * 1.2 - 1.8) / half * 0.5 + 0.5;
            pixel(&pixels, ((x * SIZE as f32) as u32).min(SIZE - 1), row)
        })
        .collect();
    eprintln!("centres : {centers:?}");
    let dominant = |p: [u8; 4]| {
        let [r, g, b, _] = p.map(u16::from);
        if r > 2 * g.max(b) && r > 40 {
            'r'
        } else if g > 2 * r.max(b) && g > 40 {
            'g'
        } else if b > 2 * r.max(g) && b > 40 {
            'b'
        } else if r > 40 && g > 40 && b < r / 2 && b < g / 2 {
            'y'
        } else {
            '?'
        }
    };
    let seen: String = centers.iter().map(|p| dominant(*p)).collect();
    assert_eq!(seen, "rbgy", "couleurs des carrés : {centers:?}");
}

/// Deux paires de carrés confondus : un dessous rouge opaque, une couche
/// superposée bleue. À gauche la couche a un alpha de sommets de 1 (elle
/// recouvre), à droite de 0 (le dessous reste visible). Aucun des deux ne
/// doit dépendre du hasard de la profondeur.
#[test]
fn bevy_pass_draws_overlays_over_coplanar_surfaces() {
    let texture = |rgb| {
        Some(Arc::new(
            TextureData::from_dds(&solid_dds(Format::Rgba8Srgb, 16, rgb)).expect("DDS de test"),
        ))
    };
    let material = |rgb, overlay| {
        Some(Arc::from([PartMaterial {
            color: [1.0; 3],
            base_color: texture(rgb),
            cutout: false,
            second_color: None,
            hidden: false,
            overlay,
            translucent: None,
            additive: false,
            occlusion: None,
            occlusion_uv1: false,
            normals: None,
            surface: None,
        }]))
    };
    let solid = Arc::new(textured_quad());
    let mut faded = textured_quad();
    for vertex in &mut faded.vertices {
        vertex.weight = 0.0;
    }
    let faded = Arc::new(faded);
    let at = |x: f32| Mat4::from_translation(Vec3::new(x, 0.0, 0.0));
    let instance = |mesh: &Arc<ModelMesh>, x, materials| ModelInstance {
        shown: Shown::Everywhere,
        pose: None,
        mesh: mesh.clone(),
        transform: at(x),
        materials,
    };
    let scene = ModelScene {
        instances: vec![
            // Couches d'abord dans la liste : l'ordre de dessin ne doit pas
            // venir de l'ordre des instances.
            instance(&solid, -0.6, material([0, 0, 255], true)),
            instance(&faded, 0.6, material([0, 0, 255], true)),
            instance(&solid, -0.6, material([255, 0, 0], false)),
            instance(&solid, 0.6, material([255, 0, 0], false)),
        ],
        ..ModelScene::default()
    };
    let camera = ModelCamera {
        eye: Vec3::new(0.0, 0.0, 4.0),
        target: Vec3::ZERO,
        ..ModelCamera::default()
    };
    let Some(pixels) = render(scene, camera, "couches-superposees") else {
        return;
    };
    let half = 4.0 * 20f32.to_radians().tan();
    let sample = |x: f32| {
        let column = ((x / half * 0.5 + 0.5) * SIZE as f32) as u32;
        pixel(&pixels, column.min(SIZE - 1), SIZE / 2).map(u16::from)
    };
    let (left, right) = (sample(-0.6), sample(0.6));
    eprintln!("gauche {left:?}, droite {right:?}");
    assert!(
        left[2] > 2 * left[0].max(40),
        "couche opaque visible : {left:?}"
    );
    assert!(
        right[0] > 2 * right[2].max(40),
        "couche transparente : {right:?}"
    );
}

/// Occlusion : un carré rouge à 3 m, un carré bleu bien plus grand 1 m
/// derrière (vue de joueur sur une carte : proche 0,05, loin 2000).
/// Le bleu est dessiné après dans la liste ; le rouge doit rester devant
/// partout, sans pixel bleu au milieu.
#[test]
fn bevy_pass_keeps_near_surfaces_in_front() {
    let material = |rgb| {
        Some(Arc::from([PartMaterial {
            color: [1.0; 3],
            base_color: Some(Arc::new(
                TextureData::from_dds(&solid_dds(Format::Rgba8Srgb, 16, rgb)).expect("DDS"),
            )),
            cutout: false,
            second_color: None,
            hidden: false,
            overlay: false,
            translucent: None,
            additive: false,
            occlusion: None,
            occlusion_uv1: false,
            normals: None,
            surface: None,
        }]))
    };
    let quad = Arc::new(textured_quad());
    let scene = ModelScene {
        instances: vec![
            ModelInstance {
                shown: Shown::Everywhere,
                pose: None,
                mesh: quad.clone(),
                transform: Mat4::from_translation(Vec3::new(0.0, 0.0, -3.0)),
                materials: material([255, 0, 0]),
            },
            ModelInstance {
                shown: Shown::Everywhere,
                pose: None,
                mesh: quad.clone(),
                transform: Mat4::from_scale_rotation_translation(
                    Vec3::splat(8.0),
                    glam::Quat::IDENTITY,
                    Vec3::new(0.0, 0.0, -4.0),
                ),
                materials: material([0, 0, 255]),
            },
        ],
        ..ModelScene::default()
    };
    let camera = ModelCamera {
        eye: Vec3::new(0.0, 0.0, 0.0),
        target: Vec3::new(0.0, 0.0, -1.0),
        near: 0.05,
        far: 2000.0,
        ..ModelCamera::default()
    };
    let Some(pixels) = render(scene, camera, "occlusion") else {
        return;
    };
    let mut blue_inside = 0;
    // Le carré rouge couvre ~23 px de côté au centre.
    for y in SIZE / 2 - 8..SIZE / 2 + 8 {
        for x in SIZE / 2 - 8..SIZE / 2 + 8 {
            let [r, _, b, _] = pixel(&pixels, x, y);
            if b > r {
                blue_inside += 1;
            }
        }
    }
    assert_eq!(blue_inside, 0, "le carré lointain passe devant le proche");
}

/// Un grand sol vu en biais, texturé par la troisième couche d'un tableau :
/// aucun pixel ne doit venir d'une couche voisine. Une couche interpolée
/// (2,9999999 tronqué en 2) donnait des traits d'une autre texture.
#[test]
fn bevy_pass_reads_a_single_layer_across_a_large_surface() {
    let texture =
        |rgb| Arc::new(TextureData::from_dds(&solid_dds(Format::Bc1Srgb, 16, rgb)).expect("DDS"));
    let layers = [
        texture([255, 0, 0]),
        texture([0, 0, 255]),
        texture([0, 255, 0]),
    ];
    let floor = Arc::new(textured_quad());
    // Un carré de 1 m couché et étiré en sol de 200 m sur 200 m.
    let transform = Mat4::from_scale_rotation_translation(
        Vec3::new(200.0, 200.0, 1.0),
        glam::Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
        Vec3::ZERO,
    );
    let instance = |base_color: &Arc<TextureData>, transform, hidden| ModelInstance {
        shown: Shown::Everywhere,
        pose: None,
        mesh: floor.clone(),
        transform,
        materials: Some(Arc::from([PartMaterial {
            color: [1.0; 3],
            base_color: Some(base_color.clone()),
            cutout: false,
            second_color: None,
            hidden,
            overlay: false,
            translucent: None,
            additive: false,
            occlusion: None,
            occlusion_uv1: false,
            normals: None,
            surface: None,
        }])),
    };
    // Les deux autres textures sont dans la scène (même tableau) mais
    // masquées : elles occupent les couches voisines.
    let scene = ModelScene {
        instances: vec![
            instance(&layers[0], Mat4::IDENTITY, true),
            instance(&layers[1], Mat4::IDENTITY, true),
            instance(&layers[2], transform, false),
        ],
        ..ModelScene::default()
    };
    let camera = ModelCamera {
        eye: Vec3::new(0.0, 1.7, 0.0),
        target: Vec3::new(0.0, 1.2, -5.0),
        near: 0.05,
        far: 2000.0,
        ..ModelCamera::default()
    };
    let Some(pixels) = render(scene, camera, "couche-unique") else {
        return;
    };
    let mut drawn = 0;
    for p in pixels.iter().filter(|p| !is_black(**p)) {
        drawn += 1;
        assert!(
            p[1] > p[0].saturating_add(40) && p[1] > p[2].saturating_add(40),
            "pixel d'une autre couche : {p:?}"
        );
    }
    assert!(
        drawn > (SIZE * SIZE / 4) as usize,
        "sol trop peu visible : {drawn}"
    );
}

/// Silhouette d'un personnage debout, centré, éclairé, sur fond noir, sans
/// le triangle de démonstration.
/// Carte (instances fixes) et héros (mobiles) dessinés ensemble : un carré
/// rouge fixe derrière un carré vert mobile, et un carré bleu fixe derrière
/// la caméra, écarté par le champ de vision sans rien changer à l'image.
#[test]
fn bevy_pass_draws_fixed_and_mobile_instances() {
    let solid = |rgb| {
        Arc::new(
            TextureData::from_dds(&solid_dds(Format::Rgba8Srgb, 16, rgb)).expect("DDS de test"),
        )
    };
    let mesh = Arc::new(textured_quad());
    let part = |texture: Arc<TextureData>| {
        Some(Arc::from([PartMaterial {
            color: [1.0; 3],
            base_color: Some(texture),
            cutout: false,
            second_color: None,
            hidden: false,
            overlay: false,
            translucent: None,
            additive: false,
            occlusion: None,
            occlusion_uv1: false,
            normals: None,
            surface: None,
        }]))
    };
    let at = |x: f32, z: f32, scale: f32| {
        Mat4::from_translation(Vec3::new(x, 0.0, z)) * Mat4::from_scale(Vec3::splat(scale))
    };
    let instance = |texture, transform| ModelInstance {
        shown: Shown::Everywhere,
        pose: None,
        mesh: mesh.clone(),
        transform,
        materials: part(texture),
    };
    let scene = ModelScene {
        fixed: Arc::new(vec![
            instance(solid([255, 0, 0]), at(0.0, -1.0, 4.0)),
            instance(solid([0, 0, 255]), at(0.0, 20.0, 4.0)),
        ]),
        instances: vec![instance(solid([0, 255, 0]), at(1.0, 0.0, 1.0))],
        ..ModelScene::default()
    };
    let camera = ModelCamera {
        eye: Vec3::new(0.0, 0.0, 6.0),
        target: Vec3::ZERO,
        ..ModelCamera::default()
    };
    let Some(pixels) = render(scene, camera, "fixe-et-mobile") else {
        return;
    };
    let half = 6.0 * 20f32.to_radians().tan();
    let at = |x: f32| {
        let u = x / half * 0.5 + 0.5;
        pixel(&pixels, (u * SIZE as f32) as u32, SIZE / 2)
    };
    let (red, green) = (at(-1.0), at(1.0));
    assert!(
        red[0] > 150 && red[1] < 40 && red[2] < 40,
        "carte : {red:?}"
    );
    assert!(green[1] > 150 && green[0] < 40, "héros : {green:?}");
}

/// Une texture qui n'arrive qu'en cours de partie (un éclair de tir), d'une
/// autre taille que les autres : elle s'affiche, et la carte garde les siennes.
#[test]
fn bevy_pass_adds_textures_that_come_later() {
    let quad = Arc::new(textured_quad());
    let square = |size, rgb, x: f32| {
        let texture = TextureData::from_dds(&solid_dds(Format::Rgba8Srgb, size, rgb));
        let material = PartMaterial {
            color: [1.0; 3],
            base_color: Some(Arc::new(texture.expect("DDS de test"))),
            cutout: false,
            second_color: None,
            hidden: false,
            overlay: false,
            translucent: None,
            additive: false,
            occlusion: None,
            occlusion_uv1: false,
            normals: None,
            surface: None,
        };
        ModelInstance {
            shown: Shown::Everywhere,
            pose: None,
            mesh: quad.clone(),
            transform: Mat4::from_translation(Vec3::X * x),
            materials: Some(Arc::from([material])),
        }
    };
    let fixed = Arc::new(vec![square(16, [255, 0, 0], -1.2)]);
    let hero = square(16, [0, 255, 0], 0.0);
    let scene = |instances| ModelScene {
        fixed: fixed.clone(),
        instances,
        ..ModelScene::default()
    };
    let camera = || ModelCamera {
        eye: Vec3::Z * 6.0,
        target: Vec3::ZERO,
        ..ModelCamera::default()
    };
    let before = scene(vec![hero.clone()]);
    let after = scene(vec![hero, square(32, [0, 0, 255], 1.2)]);
    let Some(pixels) = render_after(
        Some((before, camera())),
        after,
        camera(),
        "texture-ajoutee",
        WgpuFeatures::empty(),
        Lighting::default(),
    ) else {
        return;
    };
    let half = 6.0 * 20f32.to_radians().tan();
    for (channel, x) in [(0, -1.2f32), (1, 0.0), (2, 1.2)] {
        let u = x / half * 0.5 + 0.5;
        let color = pixel(&pixels, (u * SIZE as f32) as u32, SIZE / 2);
        assert!(color[channel] > 40, "{x} : {color:?}");
        let mut others = (0..3).filter(|other| *other != channel);
        assert!(others.all(|other| color[other] < 40), "{x} : {color:?}");
    }
}

/// Vitre bleue à moitié opaque devant un carré rouge, et lueur verte
/// additive à côté sur le même fond : violet derrière la vitre, rouge et
/// vert ajoutés sous la lueur.
#[test]
fn bevy_pass_blends_glass_and_adds_glows() {
    let solid = |rgb| {
        Arc::new(
            TextureData::from_dds(&solid_dds(Format::Rgba8Srgb, 16, rgb)).expect("DDS de test"),
        )
    };
    let mesh = Arc::new(textured_quad());
    let part = |texture: Arc<TextureData>, translucent, additive| {
        Some(Arc::from([PartMaterial {
            color: [1.0; 3],
            base_color: Some(texture),
            cutout: false,
            second_color: None,
            hidden: false,
            overlay: false,
            translucent,
            additive,
            occlusion: None,
            occlusion_uv1: false,
            normals: None,
            surface: None,
        }]))
    };
    let at = |x: f32, z: f32, scale: f32| {
        Mat4::from_translation(Vec3::new(x, 0.0, z)) * Mat4::from_scale(Vec3::splat(scale))
    };
    let scene = ModelScene {
        instances: vec![
            ModelInstance {
                shown: Shown::Everywhere,
                pose: None,
                mesh: mesh.clone(),
                transform: at(0.0, -1.0, 4.0),
                materials: part(solid([255, 0, 0]), None, false),
            },
            ModelInstance {
                shown: Shown::Everywhere,
                pose: None,
                mesh: mesh.clone(),
                transform: at(-1.0, 0.0, 1.0),
                materials: part(solid([0, 0, 255]), Some(0.5), false),
            },
            ModelInstance {
                shown: Shown::Everywhere,
                pose: None,
                mesh: mesh.clone(),
                transform: at(1.0, 0.0, 1.0),
                materials: part(solid([0, 255, 0]), None, true),
            },
        ],
        ..ModelScene::default()
    };
    let camera = ModelCamera {
        eye: Vec3::new(0.0, 0.0, 6.0),
        target: Vec3::ZERO,
        ..ModelCamera::default()
    };
    let Some(pixels) = render(scene, camera, "vitre-et-lueur") else {
        return;
    };
    let half = 6.0 * 20f32.to_radians().tan();
    let at = |x: f32| {
        let u = x / half * 0.5 + 0.5;
        pixel(&pixels, (u * SIZE as f32) as u32, SIZE / 2)
    };
    let (glass, glow, plain) = (at(-1.0), at(1.0), at(0.0));
    eprintln!("vitre {glass:?}, lueur {glow:?}, fond {plain:?}");
    assert!(
        glass[0] > 40 && glass[2] > 40 && glass[1] < 40,
        "violet : {glass:?}"
    );
    assert!(
        glow[0] > 40 && glow[1] > 150 && glow[2] < 40,
        "rouge + vert : {glow:?}"
    );
    assert!(
        plain[0] > 40 && plain[1] < 40 && plain[2] < 40,
        "rouge : {plain:?}"
    );
}

/// Matériau à deux couches : rouge en première, bleu en seconde, sur un
/// carré dont l'alpha des sommets vaut 0 à gauche et 1 à droite. Bleu à
/// gauche, rouge à droite, mélange au milieu.
#[test]
fn bevy_pass_blends_two_layers_by_vertex_alpha() {
    let solid = |rgb| {
        Arc::new(
            TextureData::from_dds(&solid_dds(Format::Rgba8Srgb, 16, rgb)).expect("DDS de test"),
        )
    };
    let (red, blue) = (solid([255, 0, 0]), solid([0, 0, 255]));
    let mut quad = textured_quad();
    for vertex in &mut quad.vertices {
        vertex.weight = if vertex.position[0] < 0.0 { 0.0 } else { 1.0 };
    }
    let scene = ModelScene {
        instances: vec![ModelInstance {
            shown: Shown::Everywhere,
            pose: None,
            mesh: Arc::new(quad),
            transform: Mat4::from_scale(Vec3::splat(4.0)),
            materials: Some(Arc::from([PartMaterial {
                color: [1.0; 3],
                base_color: Some(red),
                cutout: false,
                second_color: Some(blue),
                hidden: false,
                overlay: false,
                translucent: None,
                additive: false,
                occlusion: None,
                occlusion_uv1: false,
                normals: None,
                surface: None,
            }])),
        }],
        ..ModelScene::default()
    };
    let camera = ModelCamera {
        eye: Vec3::new(0.0, 0.0, 6.0),
        target: Vec3::ZERO,
        ..ModelCamera::default()
    };
    let Some(pixels) = render(scene, camera, "deux-couches") else {
        return;
    };
    let half = 6.0 * 20f32.to_radians().tan();
    let at = |x: f32| {
        let u = x / half * 0.5 + 0.5;
        pixel(&pixels, (u * SIZE as f32) as u32, SIZE / 2)
    };
    let (left, middle, right) = (at(-1.8), at(0.0), at(1.8));
    eprintln!("gauche {left:?}, milieu {middle:?}, droite {right:?}");
    assert!(left[2] > 3 * left[0].max(1), "gauche bleue : {left:?}");
    assert!(right[0] > 3 * right[2].max(1), "droite rouge : {right:?}");
    assert!(middle[0] > 20 && middle[2] > 20, "milieu mêlé : {middle:?}");
}

/// Décalque découpé : un carré vert dont le masque n'ouvre que la moitié
/// gauche, devant un grand carré rouge. À gauche on voit le vert, à droite
/// le rouge derrière (et non du noir).
#[test]
fn bevy_pass_cuts_out_decals_by_texture_alpha() {
    let side = 16u32;
    let mut level = Vec::new();
    for _y in 0..side {
        for x in 0..side {
            level.extend_from_slice(&[0, 255, 0, if x < side / 2 { 255 } else { 0 }]);
        }
    }
    let decal = Arc::new(TextureData {
        format: Format::Rgba8Srgb,
        width: side,
        height: side,
        mips: 1,
        data: level,
    });
    let red = Arc::new(
        TextureData::from_dds(&solid_dds(Format::Rgba8Srgb, 16, [255, 0, 0])).expect("DDS de test"),
    );
    let mesh = Arc::new(textured_quad());
    let instance = |base_color: &Arc<TextureData>, cutout, transform| ModelInstance {
        shown: Shown::Everywhere,
        pose: None,
        mesh: mesh.clone(),
        transform,
        materials: Some(Arc::from([PartMaterial {
            color: [1.0; 3],
            base_color: Some(base_color.clone()),
            cutout,
            second_color: None,
            hidden: false,
            overlay: false,
            translucent: None,
            additive: false,
            occlusion: None,
            occlusion_uv1: false,
            normals: None,
            surface: None,
        }])),
    };
    let scene = ModelScene {
        instances: vec![
            instance(
                &red,
                false,
                Mat4::from_translation(Vec3::new(0.0, 0.0, -1.0))
                    * Mat4::from_scale(Vec3::splat(4.0)),
            ),
            instance(&decal, true, Mat4::from_scale(Vec3::splat(2.0))),
        ],
        ..ModelScene::default()
    };
    let camera = ModelCamera {
        eye: Vec3::new(0.0, 0.0, 6.0),
        target: Vec3::ZERO,
        ..ModelCamera::default()
    };
    let Some(pixels) = render(scene, camera, "decalque-decoupe") else {
        return;
    };
    // Le carré de 2 m couvre ±1 m, soit ±0,46 de la demi-largeur visible.
    let half = 6.0 * 20f32.to_radians().tan();
    let at = |x: f32| {
        let u = x / half * 0.5 + 0.5;
        pixel(&pixels, (u * SIZE as f32) as u32, SIZE / 2)
    };
    let (left, right) = (at(-0.5), at(0.5));
    eprintln!("gauche {left:?}, droite {right:?}");
    assert!(
        left[1] > 2 * left[0].max(left[2]),
        "gauche verte : {left:?}"
    );
    assert!(
        right[0] > 2 * right[1].max(right[2]),
        "droite rouge (découpée) : {right:?}"
    );
}

/// Même décalque, dans le plan même du carré rouge (comme les marquages
/// au sol) : il doit gagner partout où il n'est pas découpé.
#[test]
fn bevy_pass_draws_coplanar_decals_over_their_surface() {
    let side = 16u32;
    let mut level = Vec::new();
    for _y in 0..side {
        for x in 0..side {
            level.extend_from_slice(&[0, 255, 0, if x < side / 2 { 255 } else { 0 }]);
        }
    }
    let decal = Arc::new(TextureData {
        format: Format::Rgba8Srgb,
        width: side,
        height: side,
        mips: 1,
        data: level,
    });
    let red = Arc::new(
        TextureData::from_dds(&solid_dds(Format::Rgba8Srgb, 16, [255, 0, 0])).expect("DDS de test"),
    );
    let mesh = Arc::new(textured_quad());
    // Décalque du jeu : alpha des sommets à 0, posé dans le plan du sol.
    let mut flat = textured_quad();
    for vertex in &mut flat.vertices {
        vertex.weight = 0.0;
    }
    let decal_mesh = Arc::new(flat);
    let instance = |base_color: &Arc<TextureData>, cutout, transform| ModelInstance {
        shown: Shown::Everywhere,
        pose: None,
        mesh: mesh.clone(),
        transform,
        materials: Some(Arc::from([PartMaterial {
            color: [1.0; 3],
            base_color: Some(base_color.clone()),
            cutout,
            second_color: None,
            hidden: false,
            overlay: false,
            translucent: None,
            additive: false,
            occlusion: None,
            occlusion_uv1: false,
            normals: None,
            surface: None,
        }])),
    };
    let scene = ModelScene {
        instances: vec![
            instance(
                &red,
                false,
                Mat4::from_translation(Vec3::new(0.0, 0.0, -1.0))
                    * Mat4::from_scale(Vec3::splat(4.0)),
            ),
            ModelInstance {
                shown: Shown::Everywhere,
                pose: None,
                mesh: decal_mesh,
                ..instance(&decal, true, Mat4::from_scale(Vec3::splat(2.0)))
            },
        ],
        ..ModelScene::default()
    };
    let camera = ModelCamera {
        eye: Vec3::new(0.0, 0.0, 6.0),
        target: Vec3::ZERO,
        ..ModelCamera::default()
    };
    let Some(pixels) = render(scene, camera, "decalque-coplanaire") else {
        return;
    };
    // Le carré de 2 m couvre ±1 m, soit ±0,46 de la demi-largeur visible.
    let half = 6.0 * 20f32.to_radians().tan();
    let at = |x: f32| {
        let u = x / half * 0.5 + 0.5;
        pixel(&pixels, (u * SIZE as f32) as u32, SIZE / 2)
    };
    let (left, right) = (at(-0.5), at(0.5));
    eprintln!("gauche {left:?}, droite {right:?}");
    assert!(
        left[1] > 2 * left[0].max(left[2]),
        "gauche verte : {left:?}"
    );
    assert!(
        right[0] > 2 * right[1].max(right[2]),
        "droite rouge (découpée) : {right:?}"
    );
}

/// Décalque 2 cm sous un sol (sol inégal du jeu), vu de près (1,5 m) :
/// avancé vers l'œil (5 cm par défaut), il reste visible au lieu de
/// s'enfoncer dans le sol.
#[test]
fn bevy_pass_lifts_decals_slightly_below_the_floor() {
    let green = Arc::new(TextureData {
        format: Format::Rgba8Srgb,
        width: 4,
        height: 4,
        mips: 1,
        data: [0, 255, 0, 255].repeat(16),
    });
    let red = Arc::new(
        TextureData::from_dds(&solid_dds(Format::Rgba8Srgb, 16, [255, 0, 0])).expect("DDS de test"),
    );
    let mesh = Arc::new(textured_quad());
    let instance = |base_color: &Arc<TextureData>, cutout, transform| ModelInstance {
        shown: Shown::Everywhere,
        pose: None,
        mesh: mesh.clone(),
        transform,
        materials: Some(Arc::from([PartMaterial {
            color: [1.0; 3],
            base_color: Some(base_color.clone()),
            cutout,
            second_color: None,
            hidden: false,
            overlay: false,
            translucent: None,
            additive: false,
            occlusion: None,
            occlusion_uv1: false,
            normals: None,
            surface: None,
        }])),
    };
    let scene = ModelScene {
        instances: vec![
            instance(&red, false, Mat4::from_scale(Vec3::splat(4.0))),
            instance(
                &green,
                true,
                Mat4::from_translation(Vec3::new(0.0, 0.0, -0.02))
                    * Mat4::from_scale(Vec3::splat(0.5)),
            ),
        ],
        ..ModelScene::default()
    };
    let camera = ModelCamera {
        eye: Vec3::new(0.0, 0.0, 1.5),
        target: Vec3::ZERO,
        ..ModelCamera::default()
    };
    let Some(pixels) = render(scene, camera, "decalque-sous-le-sol") else {
        return;
    };
    let centre = pixel(&pixels, SIZE / 2, SIZE / 2);
    let edge = pixel(&pixels, SIZE / 20, SIZE / 2);
    eprintln!("centre {centre:?}, bord {edge:?}");
    assert!(
        centre[1] > 2 * centre[0].max(centre[2]),
        "décalque enfoncé : {centre:?}"
    );
    assert!(
        edge[0] > 2 * edge[1].max(edge[2]),
        "sol rouge autour : {edge:?}"
    );
}

/// Carré gris (`shade` : 1 blanc) de `scale` mètres, tourné vers le haut
/// (+Y), à `at`.
fn floor(
    mesh: &Arc<ModelMesh>,
    at: Vec3,
    scale: f32,
    shade: f32,
    occlusion: Option<[u8; 3]>,
) -> ModelInstance {
    let white =
        Arc::new(TextureData::from_dds(&solid_dds(Format::Rgba8Srgb, 8, [255; 3])).unwrap());
    ModelInstance {
        shown: Shown::Everywhere,
        pose: None,
        mesh: mesh.clone(),
        transform: Mat4::from_translation(at)
            * Mat4::from_rotation_x(-std::f32::consts::FRAC_PI_2)
            * Mat4::from_scale(Vec3::splat(scale)),
        materials: Some(Arc::from([PartMaterial {
            color: [shade; 3],
            base_color: Some(white),
            cutout: false,
            second_color: None,
            hidden: false,
            overlay: false,
            translucent: None,
            additive: false,
            occlusion: occlusion.map(|rgb| {
                Arc::new(TextureData::from_dds(&solid_dds(Format::Rgba8, 8, rgb)).unwrap())
            }),
            occlusion_uv1: false,
            normals: None,
            surface: None,
        }])),
    }
}

/// Caméra au-dessus de l'origine, regardant presque à la verticale :
/// +X vers la droite de l'image.
fn camera_above(height: f32) -> ModelCamera {
    ModelCamera {
        eye: Vec3::new(0.0, height, 0.05 * height),
        target: Vec3::ZERO,
        near: 0.1,
        far: 100.0,
        ..ModelCamera::default()
    }
}

/// Colonne de l'image où tombe `x` (mètres) au sol, vu de `camera_above`.
fn column(x: f32, height: f32) -> u32 {
    let half = height * 20f32.to_radians().tan();
    ((x / half * 0.5 + 0.5) * SIZE as f32).clamp(0.0, SIZE as f32 - 1.0) as u32
}

fn luminance(p: [u8; 4]) -> u32 {
    u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2])
}

/// Occlusion ambiante : un sol à occlusion noire est plus sombre que le
/// même sans occlusion ; occlusion désactivée, ils sont pareils.
#[test]
fn bevy_pass_darkens_the_ambient_with_occlusion() {
    let mesh = Arc::new(textured_quad());
    let scene = || ModelScene {
        instances: vec![
            floor(&mesh, Vec3::new(-1.5, 0.0, 0.0), 2.5, 0.3, Some([0, 0, 0])),
            floor(&mesh, Vec3::new(1.5, 0.0, 0.0), 2.5, 0.3, None),
        ],
        ..ModelScene::default()
    };
    let lit = |occlusion: bool, dump: &str| {
        render_with(
            scene(),
            camera_above(8.0),
            dump,
            WgpuFeatures::empty(),
            Lighting {
                occlusion,
                ..Lighting::default()
            },
        )
    };
    let Some(on) = lit(true, "occlusion-activee") else {
        return;
    };
    let row = SIZE / 2;
    let (left, right) = (
        pixel(&on, column(-1.5, 8.0), row),
        pixel(&on, column(1.5, 8.0), row),
    );
    eprintln!("occlusion activée : {left:?} / {right:?}");
    assert!(
        luminance(left) + 30 < luminance(right),
        "l'occlusion noire assombrit : {left:?} / {right:?}"
    );
    let off = lit(false, "occlusion-desactivee").expect("adaptateur");
    let (left, right) = (
        pixel(&off, column(-1.5, 8.0), row),
        pixel(&off, column(1.5, 8.0), row),
    );
    assert!(
        luminance(left).abs_diff(luminance(right)) <= 6,
        "occlusion désactivée : {left:?} / {right:?}"
    );
}

/// Sondes de ciel de tous les rendus de ce fichier : ciel caché à gauche
/// (x < 0), dégagé à droite. Sans effet si `Lighting::sky` est faux.
fn half_open_sky() -> SkyProbes {
    let size = UVec3::new(10, 6, 10);
    let values = (0..size.element_product()).map(|i| match i % size.x {
        0..5 => Vec4::ZERO,
        _ => Vec4::new(0.0, 0.5, 0.0, 1.0),
    });
    // Décalage de carte non nul : à compenser par le shader.
    let origin = Vec3::new(-9.0, -8.0, -9.0);
    SkyProbes {
        grid: Some(Arc::new(SkyGrid::new(origin, 2.0, size, values))),
        offset: 3.0,
    }
}

/// Ombres de lampes de tous les rendus de ce fichier : un obstacle à 10 cm
/// de chaque lampe du côté +X, rien ailleurs. Sans effet si
/// `Lighting::lamp_shadows` est faux.
fn half_blocked_lamps(lights: &[MapLight]) -> LampShadows {
    let texels = lights
        .iter()
        .flat_map(|light| {
            let frame = LampFrame::new(light);
            (0..SIDE * SIDE).map(move |i| {
                let blocked = frame.direction(i % SIDE, i / SIDE).x > 0.0;
                half::f16::from_f32(if blocked { 0.1 } else { 64.0 })
            })
        })
        .collect();
    LampShadows {
        maps: LampMaps::new(texels).map(Arc::new),
    }
}

/// Ombres des lampes : le côté caché ne reçoit plus rien, l'autre ne change
/// pas ; pour une lampe ponctuelle, un cône étroit et un cône large.
#[test]
fn bevy_pass_hides_lamps_behind_obstacles() {
    let mesh = Arc::new(textured_quad());
    let down = Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2);
    let lamp = |position: Vec3, radiance: f32, cone: Option<f32>| MapLight {
        position,
        rotation: down,
        radiance: [radiance; 3],
        cone,
        projected: false,
        projection: None,
    };
    for cone in [None, Some(0.95), Some(1.3)] {
        for reflections in [Reflections::Off, Reflections::Medium] {
            let shot = |lamp_shadows: bool| {
                let scene = ModelScene {
                    instances: vec![floor(&mesh, Vec3::ZERO, 12.0, 0.3, None)],
                    // Une première lampe, éteinte : la seconde lit la sienne.
                    lights: Arc::new(vec![
                        lamp(Vec3::new(0.0, 9.0, 0.0), 0.0, None),
                        lamp(Vec3::new(0.0, 2.0, 0.0), 6.0, cone),
                    ]),
                    ..ModelScene::default()
                };
                let lighting = Lighting {
                    lamp_shadows,
                    reflections,
                    ..Lighting::default()
                };
                let dump = format!("lampes-{cone:?}-{reflections:?}-{lamp_shadows}");
                render_with(
                    scene,
                    camera_above(8.0),
                    &dump,
                    WgpuFeatures::empty(),
                    lighting,
                )
            };
            let Some(with) = shot(true) else {
                return;
            };
            let without = shot(false).expect("adaptateur");
            let at = |image: &[[u8; 4]], x| luminance(pixel(image, column(x, 8.0), SIZE / 2));
            let (open, hidden) = (at(&with, -1.2), at(&with, 1.2));
            let (open_before, hidden_before) = (at(&without, -1.2), at(&without, 1.2));
            eprintln!("{cone:?} : {open_before} → {open} / {hidden_before} → {hidden}");
            assert!(open.abs_diff(open_before) <= 3, "{open_before} → {open}");
            assert!(hidden + 40 < hidden_before, "{hidden_before} → {hidden}");
        }
    }
}

/// Sondes de ciel : l'ambiance baisse là où le ciel est caché, et ne change
/// pas là où il est dégagé ; de même pour les reflets du ciel.
#[test]
fn bevy_pass_darkens_the_ambient_without_sky() {
    let mesh = Arc::new(textured_quad());
    for reflections in [Reflections::Off, Reflections::Medium] {
        let shot = |sky: bool| {
            let quad = |x: f32| {
                let mut instance = floor(&mesh, Vec3::new(x, 0.0, 0.0), 2.5, 0.3, None);
                let mut material = instance.materials.as_ref().unwrap()[0].clone();
                material.surface = Some(Arc::new(
                    TextureData::from_dds(&solid_dds(Format::Rgba8, 8, [255, 200, 0])).unwrap(),
                ));
                instance.materials = Some(Arc::from([material]));
                instance
            };
            let scene = ModelScene {
                instances: vec![quad(-2.2), quad(2.2)],
                ..ModelScene::default()
            };
            let lighting = Lighting {
                sky,
                reflections,
                ..Lighting::default()
            };
            let dump = format!("ciel-{sky}-{reflections:?}");
            let none = WgpuFeatures::empty();
            render_with(scene, camera_above(10.0), &dump, none, lighting)
        };
        let Some(with) = shot(true) else {
            return;
        };
        let without = shot(false).expect("adaptateur");
        let row = SIZE / 2;
        let at = |image: &[[u8; 4]], x| luminance(pixel(image, column(x, 10.0), row));
        let (left, right) = (at(&with, -2.2), at(&with, 2.2));
        let (left_before, right_before) = (at(&without, -2.2), at(&without, 2.2));
        eprintln!("{reflections:?} : {left_before} → {left} / {right_before} → {right}");
        assert!(left + 20 < left_before, "{left_before} → {left}");
        assert!(
            right.abs_diff(right_before) <= 6,
            "{right_before} → {right}"
        );
    }
}

/// Jeu d'UV de l'occlusion : une texture à moitié noire, lue dans sa moitié
/// noire par le premier jeu et blanche par le second.
#[test]
fn bevy_pass_reads_occlusion_with_the_chosen_uv_set() {
    let mut quad = textured_quad();
    for vertex in &mut quad.vertices {
        vertex.uv = [0.25, 0.5];
        vertex.uv1 = [0.75, 0.5];
    }
    let mesh = Arc::new(quad);
    let mut dds = solid_dds(Format::Rgba8, 8, [255; 3]);
    // Premier niveau après les en-têtes DDS et DX10 : 4 texels noirs par ligne.
    for row in dds[148..148 + 8 * 8 * 4].chunks_mut(8 * 4) {
        row[..4 * 4].fill(0);
    }
    let texture = Arc::new(TextureData::from_dds(&dds).unwrap());
    let with_set = |x: f32, second: bool| {
        let mut instance = floor(&mesh, Vec3::new(x, 0.0, 0.0), 2.5, 0.3, None);
        let mut material = instance.materials.as_ref().unwrap()[0].clone();
        material.occlusion = Some(texture.clone());
        material.occlusion_uv1 = second;
        instance.materials = Some(Arc::from([material]));
        instance
    };
    let scene = ModelScene {
        instances: vec![with_set(-1.5, false), with_set(1.5, true)],
        ..ModelScene::default()
    };
    let Some(pixels) = render(scene, camera_above(8.0), "occlusion-jeu-uv") else {
        return;
    };
    let row = SIZE / 2;
    let (first, second) = (
        pixel(&pixels, column(-1.5, 8.0), row),
        pixel(&pixels, column(1.5, 8.0), row),
    );
    assert!(
        luminance(first) + 30 < luminance(second),
        "premier jeu (noir) : {first:?} / second (blanc) : {second:?}"
    );
}

/// Six textures carrées de même taille : sous GL, wgpu prenait leur tableau
/// pour un cube. Chaque surface doit garder sa couleur.
#[test]
fn bevy_pass_reads_arrays_of_six_textures() {
    let mesh = Arc::new(textured_quad());
    // Avec la couche blanche ajoutée à chaque scène ou sans elle : de 4 à 7
    // textures, un des tableaux a 6 couches.
    for count in 4..=7usize {
        let colors: Vec<[u8; 3]> = (0..count)
            .map(|i| [[220, 30, 30], [30, 220, 30], [30, 30, 220]][i % 3].map(|c| c - i as u8))
            .collect();
        let place = |i: usize| (i as f32 - (count as f32 - 1.0) / 2.0) * 0.75;
        let instances = colors
            .iter()
            .enumerate()
            .map(|(i, rgb)| {
                let mut instance = floor(&mesh, Vec3::new(place(i), 0.0, 0.0), 0.7, 1.0, None);
                let mut material = instance.materials.as_ref().unwrap()[0].clone();
                material.base_color = Some(Arc::new(
                    TextureData::from_dds(&solid_dds(Format::Rgba8Srgb, 8, *rgb)).unwrap(),
                ));
                instance.materials = Some(Arc::from([material]));
                instance
            })
            .collect();
        let scene = ModelScene {
            instances,
            ..ModelScene::default()
        };
        let Some(pixels) = render(scene, camera_above(8.0), "six-textures") else {
            return;
        };
        for (i, rgb) in colors.iter().enumerate() {
            let seen = pixel(&pixels, column(place(i), 8.0), SIZE / 2);
            let strongest = |c: &[u8]| (0..3).max_by_key(|k| c[*k]);
            assert_eq!(
                strongest(&seen),
                strongest(rgb),
                "{count} textures, n° {i} : {seen:?} au lieu de {rgb:?}"
            );
        }
    }
}

/// Relief : une normale penchée vers le soleil éclaircit la surface, à
/// l'opposé elle l'assombrit, le long de U comme de V (vert vers le haut de
/// la texture) ; coupé, plus de différence.
#[test]
fn bevy_pass_tilts_surfaces_with_normal_textures() {
    let mut quad = textured_quad();
    for vertex in &mut quad.vertices {
        vertex.tangent = [127, 0, 0, 127];
    }
    let mesh = Arc::new(quad);
    let tilted = |x: f32, rgb: [u8; 3]| {
        let mut instance = floor(&mesh, Vec3::new(x, 0.0, 0.0), 2.5, 0.4, None);
        let mut material = instance.materials.as_ref().unwrap()[0].clone();
        material.normals = Some(Arc::new(
            TextureData::from_dds(&solid_dds(Format::Rgba8, 8, rgb)).unwrap(),
        ));
        instance.materials = Some(Arc::from([material]));
        instance
    };
    // (azimut du soleil, normale vers lui, normale à l'opposé). Le carré est
    // couché : U va vers +X, le haut de la texture vers -Z.
    for (azimuth, toward, away) in [
        (90.0, [200, 128, 255], [56, 128, 255]),
        (180.0, [128, 200, 255], [128, 56, 255]),
    ] {
        for relief in [true, false] {
            let scene = ModelScene {
                instances: vec![tilted(-1.5, toward), tilted(1.5, away)],
                ..ModelScene::default()
            };
            let lighting = Lighting {
                relief,
                sun: Some(Sun {
                    azimuth,
                    elevation: 40.0,
                }),
                ..Lighting::default()
            };
            let dump = format!("relief-{azimuth}-{relief}");
            let none = WgpuFeatures::empty();
            let Some(pixels) = render_with(scene, camera_above(8.0), &dump, none, lighting) else {
                return;
            };
            let at = |x: f32| luminance(pixel(&pixels, column(x, 8.0), SIZE / 2));
            let (left, right) = (at(-1.5), at(1.5));
            if relief {
                assert!(left > right + 30, "soleil {azimuth} : {left} / {right}");
            } else {
                assert!(left.abs_diff(right) <= 6, "coupé : {left} / {right}");
            }
        }
    }
}

/// Changer de réglage en cours de jeu donne la même image que de démarrer
/// avec, y compris quand le rendu est agrandi.
#[test]
fn bevy_pass_switches_settings_while_running() {
    let mesh = Arc::new(textured_quad());
    let scene = || {
        let mut instance = floor(&mesh, Vec3::ZERO, 4.0, 0.05, None);
        let mut material = instance.materials.as_ref().unwrap()[0].clone();
        material.surface = Some(Arc::new(
            TextureData::from_dds(&solid_dds(Format::Rgba8, 8, [128, 150, 0])).unwrap(),
        ));
        instance.materials = Some(Arc::from([material]));
        ModelScene {
            instances: vec![instance],
            ..ModelScene::default()
        }
    };
    let settings = |reflections, scale| {
        let lighting = Lighting {
            reflections,
            sun: Some(Sun {
                azimuth: 0.0,
                elevation: 87.0,
            }),
            ..Lighting::default()
        };
        let resolution = Resolution {
            scale,
            antialiasing: true,
        };
        (lighting, resolution)
    };
    let shot = |first, later, dump: &str| {
        let none = WgpuFeatures::empty();
        render_switching(first, later, None, scene(), camera_above(8.0), dump, none)
    };
    let off = settings(Reflections::Off, 0.5);
    for (name, wanted) in [
        ("reflets", settings(Reflections::Medium, 0.5)),
        ("echelle", settings(Reflections::Medium, 1.0)),
        ("autre-echelle", settings(Reflections::Simple, 0.75)),
    ] {
        let Some(direct) = shot(wanted, None, &format!("direct-{name}")) else {
            return;
        };
        let before = shot(off, None, "avant").unwrap();
        assert_ne!(direct, before, "{name} : le réglage ne change rien");
        let switched = shot(off, Some(wanted), &format!("change-{name}")).unwrap();
        assert_eq!(direct, switched, "{name}");
    }
}

/// Reflets : une surface lisse renvoie le soleil vers l'œil placé dans l'axe
/// du reflet, une mate non ; coupés, les deux sont pareilles. Le reflet d'une
/// lampe n'apparaît qu'au niveau moyen, avec les deux formules.
#[test]
fn bevy_pass_reflects_the_sun_and_the_lamps() {
    let mesh = Arc::new(textured_quad());
    let shiny = |x: f32, rgb: Option<[u8; 3]>| {
        let mut instance = floor(&mesh, Vec3::new(x, 0.0, 0.0), 2.5, 0.05, None);
        let mut material = instance.materials.as_ref().unwrap()[0].clone();
        material.surface = rgb
            .map(|rgb| Arc::new(TextureData::from_dds(&solid_dds(Format::Rgba8, 8, rgb)).unwrap()));
        instance.materials = Some(Arc::from([material]));
        instance
    };
    let shot = |reflections: Reflections, elevation: f32, lamp: bool| {
        let light = MapLight {
            // Sur le trajet du reflet entre le carré de gauche et l'œil.
            position: Vec3::new(-1.97, 2.5, 0.0),
            rotation: Quat::IDENTITY,
            radiance: [3.0; 3],
            cone: None,
            projected: false,
            projection: None,
        };
        let scene = ModelScene {
            // Plastique : lisse à gauche, rugueux à droite.
            instances: vec![
                shiny(-1.5, Some([128, 150, 0])),
                shiny(1.5, Some([128, 0, 0])),
            ],
            lights: Arc::new(if lamp { vec![light] } else { Vec::new() }),
            ..ModelScene::default()
        };
        let lighting = Lighting {
            reflections,
            sun: Some(Sun {
                azimuth: 0.0,
                elevation,
            }),
            ..Lighting::default()
        };
        let dump = format!("reflets-{reflections:?}-{elevation}-{lamp}");
        let none = WgpuFeatures::empty();
        let pixels = render_with(scene, camera_above(8.0), &dump, none, lighting)?;
        let at = |x: f32| luminance(pixel(&pixels, column(x, 8.0), SIZE / 2));
        Some((at(-1.5), at(1.5)))
    };
    // Soleil au zénith, comme l'œil : reflet vers la caméra.
    let Some((left, right)) = shot(Reflections::Off, 87.0, false) else {
        return;
    };
    assert_eq!(left, right, "coupés : la brillance ne change rien");
    let none = shot(Reflections::Off, -90.0, true).unwrap();
    for level in [Reflections::Simple, Reflections::Medium, Reflections::Blinn] {
        let (left, right) = shot(level, 87.0, false).unwrap();
        assert!(left > right + 15, "soleil, {level:?} : {left} / {right}");
        // Soleil sous l'horizon : seule la lampe éclaire.
        let (with, _) = shot(level, -90.0, true).unwrap();
        let (without, _) = shot(level, -90.0, false).unwrap();
        eprintln!("{level:?} : lampe {with}, sans {without}, coupés {none:?}");
    }
    let simple = shot(Reflections::Simple, -90.0, true).unwrap().0;
    let medium = shot(Reflections::Medium, -90.0, true).unwrap().0;
    let blinn = shot(Reflections::Blinn, -90.0, true).unwrap().0;
    assert!(medium > simple + 10, "lampe : {simple} / {medium}");
    assert!(blinn > simple + 10, "lampe, Blinn : {simple} / {blinn}");
}

/// Lumière de la carte : rouge, au-dessus de la gauche d'un grand sol ;
/// la gauche rougit, la droite (hors de portée) non. Niveau bas : aucune.
#[test]
fn bevy_pass_lights_the_floor_near_map_lights() {
    let mesh = Arc::new(textured_quad());
    let scene = || ModelScene {
        instances: vec![floor(&mesh, Vec3::ZERO, 12.0, 0.3, None)],
        lights: Arc::new(vec![MapLight {
            position: Vec3::new(-2.5, 0.8, 0.0),
            rotation: Quat::IDENTITY,
            radiance: [3.0, 0.0, 0.0],
            cone: None,
            projected: false,
            projection: None,
        }]),
        ..ModelScene::default()
    };
    let lit = |level, dump: &str| {
        render_with(
            scene(),
            camera_above(8.0),
            dump,
            WgpuFeatures::empty(),
            Lighting {
                level,
                ..Lighting::default()
            },
        )
    };
    let Some(pixels) = lit(LightingLevel::Medium, "lumiere-carte") else {
        return;
    };
    let row = SIZE / 2;
    let (left, right) = (
        pixel(&pixels, column(-2.5, 8.0), row),
        pixel(&pixels, column(2.5, 8.0), row),
    );
    eprintln!("lumière : {left:?} / {right:?}");
    assert!(
        u32::from(left[0]) > u32::from(right[0]) + 40 && left[0] > left[1],
        "sous la lumière rouge : {left:?} / loin : {right:?}"
    );
    let dark = lit(LightingLevel::Low, "lumiere-carte-basse").expect("adaptateur");
    let (left, right) = (
        pixel(&dark, column(-2.5, 8.0), row),
        pixel(&dark, column(2.5, 8.0), row),
    );
    assert!(
        luminance(left).abs_diff(luminance(right)) <= 6,
        "niveau bas, pas de lumière de la carte : {left:?} / {right:?}"
    );
}

/// Ombre du soleil : un carré à 2 m au-dessus d'un sol, soleil à 45° vers
/// +X ; son ombre tombe 2 m vers -X, le sol en +X reste éclairé.
#[test]
fn bevy_pass_casts_sun_shadows() {
    let mesh = Arc::new(textured_quad());
    let scene = ModelScene {
        fixed: Arc::new(vec![
            floor(&mesh, Vec3::ZERO, 16.0, 1.0, None),
            floor(&mesh, Vec3::new(0.0, 2.0, 0.0), 1.5, 1.0, None),
        ]),
        ..ModelScene::default()
    };
    let Some(pixels) = render_with(
        scene,
        camera_above(10.0),
        "ombre-soleil",
        WgpuFeatures::empty(),
        Lighting {
            sun: Some(Sun {
                azimuth: 90.0,
                elevation: 45.0,
            }),
            shadows: ShadowQuality::Low,
            ..Lighting::default()
        },
    ) else {
        return;
    };
    let row = SIZE / 2;
    let (shadow, lit) = (
        pixel(&pixels, column(-2.0, 10.0), row),
        pixel(&pixels, column(2.5, 10.0), row),
    );
    eprintln!("ombre : {shadow:?} / éclairé : {lit:?}");
    assert!(
        luminance(shadow) + 60 < luminance(lit),
        "ombre du carré : {shadow:?} / sol éclairé : {lit:?}"
    );
}

/// Le corps du joueur à la première personne : son ombre sans lui. L'arme
/// devant la caméra : elle, sans son ombre.
#[test]
fn bevy_pass_separates_a_model_from_its_shadow() {
    let mesh = Arc::new(textured_quad());
    let shot = |shown: Shown| {
        let square = floor(&mesh, Vec3::new(0.0, 2.0, 0.0), 1.5, 0.0, None);
        let scene = ModelScene {
            fixed: Arc::new(vec![floor(&mesh, Vec3::ZERO, 16.0, 1.0, None)]),
            instances: vec![ModelInstance { shown, ..square }],
            ..ModelScene::default()
        };
        let lighting = Lighting {
            sun: Some(Sun {
                azimuth: 90.0,
                elevation: 45.0,
            }),
            shadows: ShadowQuality::Low,
            ..Lighting::default()
        };
        let dump = format!("sans-ombre-{shown:?}");
        let none = WgpuFeatures::empty();
        let pixels = render_with(scene, camera_above(10.0), &dump, none, lighting)?;
        let at = |x| luminance(pixel(&pixels, column(x, 10.0), SIZE / 2));
        // Le carré noir, puis son ombre, comparés au sol éclairé.
        Some([0.0, -2.0].map(|x| at(x) + 60 < at(2.5)))
    };
    let Some(both) = shot(Shown::Everywhere) else {
        return;
    };
    assert_eq!(both, [true, true]);
    assert_eq!(shot(Shown::View), Some([true, false]));
    assert_eq!(shot(Shown::Held(1.0)), Some([true, false]));
    // Agrandi, il couvre aussi la place de son ombre.
    assert_eq!(shot(Shown::Held(2.4)), Some([true, true]));
    assert_eq!(shot(Shown::Shadow), Some([false, true]));
}

/// Une lumière reste allumée même si beaucoup d'autres, plus proches de la
/// caméra et plus fortes, sont dans la vue (elles étaient 8 au plus).
#[test]
fn bevy_pass_keeps_every_map_light_on() {
    let mesh = Arc::new(textured_quad());
    let light = |position: Vec3, radiance: [f32; 3]| MapLight {
        position,
        rotation: Quat::IDENTITY,
        radiance,
        cone: None,
        projected: false,
        projection: None,
    };
    // 40 lumières bleues tout près de l'œil, trop loin du sol pour y compter.
    let mut lights: Vec<_> = (0..40)
        .map(|i| light(Vec3::new(i as f32 * 0.02, 7.0, 0.3), [0.0, 0.0, 0.05]))
        .collect();
    lights.push(light(Vec3::new(-2.5, 0.8, 0.0), [1.0, 0.0, 0.0]));
    let scene = ModelScene {
        instances: vec![floor(&mesh, Vec3::ZERO, 12.0, 0.3, None)],
        lights: Arc::new(lights),
        ..ModelScene::default()
    };
    let Some(pixels) = render(scene, camera_above(8.0), "lumieres-nombreuses") else {
        return;
    };
    let row = SIZE / 2;
    let (left, right) = (
        pixel(&pixels, column(-2.5, 8.0), row),
        pixel(&pixels, column(2.5, 8.0), row),
    );
    assert!(
        u32::from(left[0]) > u32::from(right[0]) + 25,
        "sous la lumière rouge : {left:?} / loin : {right:?}"
    );
}

/// Un obstacle très haut (600 m) ombre le sol tout près de la caméra, comme
/// un obstacle proche.
#[test]
fn bevy_pass_casts_shadows_from_very_high() {
    let mesh = Arc::new(textured_quad());
    let height = 600.0;
    let scene = ModelScene {
        fixed: Arc::new(vec![
            floor(&mesh, Vec3::ZERO, 16.0, 1.0, None),
            // Soleil à 45° vers +X : l'ombre tombe `height` mètres vers -X.
            floor(&mesh, Vec3::new(height - 2.0, height, 0.0), 1.5, 1.0, None),
        ]),
        ..ModelScene::default()
    };
    let Some(pixels) = render_with(
        scene,
        camera_above(10.0),
        "ombre-haute",
        WgpuFeatures::empty(),
        Lighting {
            sun: Some(Sun {
                azimuth: 90.0,
                elevation: 45.0,
            }),
            shadows: ShadowQuality::Low,
            ..Lighting::default()
        },
    ) else {
        return;
    };
    let row = SIZE / 2;
    let (shadow, lit) = (
        pixel(&pixels, column(-2.0, 10.0), row),
        pixel(&pixels, column(2.5, 10.0), row),
    );
    assert!(
        luminance(shadow) + 60 < luminance(lit),
        "ombre : {shadow:?} / éclairé : {lit:?}"
    );
}

/// Les zones d'ombre sont gardées d'une image à l'autre : quand un objet
/// mobile, la carte ou la caméra change, l'image doit être la même que si
/// elle avait été dessinée directement.
#[test]
fn bevy_pass_refreshes_kept_shadows() {
    let mesh = Arc::new(textured_quad());
    let scene = |x: f32| ModelScene {
        fixed: Arc::new(vec![
            floor(&mesh, Vec3::ZERO, 16.0, 1.0, None),
            floor(&mesh, Vec3::new(x, 2.0, -2.5), 1.2, 1.0, None),
        ]),
        instances: vec![floor(&mesh, Vec3::new(-x, 2.0, 2.5), 1.2, 1.0, None)],
        ..ModelScene::default()
    };
    let lighting = Lighting {
        sun: Some(Sun {
            azimuth: 90.0,
            elevation: 45.0,
        }),
        shadows: ShadowQuality::Low,
        ..Lighting::default()
    };
    let far_away = ModelCamera {
        eye: Vec3::new(500.0, 30.0, 0.0),
        target: Vec3::ZERO,
        ..camera_above(10.0)
    };
    let draw = |before, dump: &str| {
        render_after(
            before,
            scene(1.0),
            camera_above(10.0),
            dump,
            WgpuFeatures::empty(),
            lighting,
        )
    };
    let Some(direct) = draw(None, "ombres-directes") else {
        return;
    };
    for (name, before) in [
        ("objets déplacés", (scene(-1.0), camera_above(10.0))),
        ("caméra déplacée", (scene(1.0), far_away)),
    ] {
        let kept = draw(Some(before), "ombres-gardees").expect("adaptateur");
        let different = direct
            .iter()
            .zip(&kept)
            .filter(|(a, b)| luminance(**a).abs_diff(luminance(**b)) > 6)
            .count();
        assert_eq!(different, 0, "{name} : pixels différents");
    }
}

/// Ombre au loin : à 100 m et à 400 m de la caméra (deuxième zone et
/// au-delà), un toit ombre encore le sol, et le sol à côté reste éclairé.
#[test]
fn bevy_pass_keeps_sun_shadows_far_from_the_camera() {
    let mesh = Arc::new(textured_quad());
    for distance in [100.0f32, 400.0] {
        let size = distance * 0.15;
        let scene = ModelScene {
            fixed: Arc::new(vec![
                floor(&mesh, Vec3::ZERO, distance * 2.0, 1.0, None),
                floor(&mesh, Vec3::new(0.0, size, 0.0), size, 1.0, None),
            ]),
            ..ModelScene::default()
        };
        let Some(pixels) = render_with(
            scene,
            ModelCamera {
                far: 2000.0,
                ..camera_above(distance)
            },
            "ombre-lointaine",
            WgpuFeatures::empty(),
            Lighting {
                sun: Some(Sun {
                    azimuth: 90.0,
                    elevation: 45.0,
                }),
                shadows: ShadowQuality::Low,
                ..Lighting::default()
            },
        ) else {
            return;
        };
        let row = SIZE / 2;
        let (shadow, lit) = (
            pixel(&pixels, column(-size, distance), row),
            pixel(&pixels, column(size * 1.3, distance), row),
        );
        assert!(
            luminance(shadow) + 60 < luminance(lit),
            "à {distance} m, ombre : {shadow:?} / éclairé : {lit:?}"
        );
    }
}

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
