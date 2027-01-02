// SPDX-License-Identifier: MIT
//! Point d'entrée du client Prométhée.
//!
//! Usage : `promethee [--backend <nom>] [--hero <nom> | --no-hero] [--fps]`
//! (`promethee --help` pour le détail, voir [`cli`]).
//!
//! Les réglages viennent de `promethee.toml`, à côté de l'exécutable (voir
//! [`config`]). Pour le backend, l'ordre de priorité est : `--backend`, puis
//! la variable `WGPU_BACKEND`, puis le fichier, puis le défaut de la
//! plateforme (voir `client_render::backend`).

mod anim;
#[cfg(not(target_arch = "wasm32"))]
mod captures;
mod cli;
mod combat;
mod config;
mod diagnostics;
mod effects;
mod frame_limit;
mod fx;
mod gear;
#[cfg(not(target_arch = "wasm32"))]
mod lamps;
mod menu;
#[cfg(not(target_arch = "wasm32"))]
mod network;
#[cfg(not(target_arch = "wasm32"))]
mod probes;
mod sandbox;
mod settings;
mod sim;
mod sounds;
mod viewer;

use bevy::prelude::*;
use bevy::render::RenderPlugin;
use bevy::render::settings::{Backends, WgpuSettings};
use client_assets::library::{self, Category, Library};
use client_assets::model;
use client_assets::shader_index;
use client_render::{PrometheeRenderPlugin, backend, recovery};

use config::Config;
use frame_limit::FrameLimitPlugin;
use promethee_kits::range::RangeFile;

/// Messages de démarrage (configuration, contenu), journalisés une fois le
/// journal prêt : il n'existe pas encore quand on lit les fichiers.
#[derive(Resource)]
struct StartupNotes(Vec<String>);

/// Contenu installé dans `resources/`, validé au démarrage.
#[derive(Resource, Default)]
pub struct ContentLibrary(pub Library);

fn main() {
    let options = match cli::parse(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("promethee : {error}\n\n{}", cli::USAGE);
            std::process::exit(2);
        }
    };
    if options.help {
        println!("{}", cli::USAGE);
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    let captures = match options.captures.as_deref() {
        Some(path) => match captures::Plan::load(path.as_ref()) {
            Ok(plan) => Some(plan),
            Err(error) => {
                eprintln!("promethee : --captures : {error}");
                std::process::exit(2);
            }
        },
        None => None,
    };
    #[cfg(not(target_arch = "wasm32"))]
    let fixed_size = captures.as_ref().map(captures::Plan::size).or(options.size);
    #[cfg(target_arch = "wasm32")]
    let fixed_size = options.size;
    let (mut config, mut notes) = if cfg!(target_arch = "wasm32") {
        (Config::default(), Vec::new())
    } else {
        config::load(config::path().as_deref())
    };
    if let Some(quality) = options.quality {
        config.graphics.quality = quality;
    }
    config.graphics.apply_quality();
    // Mesures : aucune limite d'images par seconde.
    #[cfg(not(target_arch = "wasm32"))]
    let planned_map = captures.as_ref().and_then(captures::Plan::map);
    #[cfg(target_arch = "wasm32")]
    let planned_map: Option<&str> = None;
    #[cfg(not(target_arch = "wasm32"))]
    if captures.as_ref().is_some_and(captures::Plan::measures) {
        config.graphics.vsync = false;
        config.graphics.max_fps = 0;
        config.debug.log_fps = true;
    }
    #[cfg(not(target_arch = "wasm32"))]
    let measuring = captures.is_some();
    #[cfg(target_arch = "wasm32")]
    let measuring = false;
    let library = if cfg!(target_arch = "wasm32") {
        Library::default()
    } else {
        let root = config.assets.resolve(config::exe_dir().as_deref());
        let library = library::scan(&root);
        notes.push(format!(
            "contenu ({}) : {} héros, {} map(s)",
            root.display(),
            library.of(Category::Hero).count(),
            library.of(Category::Map).count()
        ));
        for package in &library.packages {
            notes.push(format!("  {}", package.manifest.name));
        }
        notes.extend(library.problems.iter().cloned());
        library
    };
    let hero = options.hero.as_deref().unwrap_or(&config.preview.hero);
    let shown = load_hero(&library, hero, &mut notes);
    let kit = hero_kit(&library, hero, &mut notes);
    let map = options
        .map
        .as_deref()
        .or(planned_map)
        .unwrap_or(&config.preview.map);
    let connected = is_connected(&options, &config, hero);
    let filter = map_filter(
        options.map_hide.as_deref(),
        options.map_overlay.as_deref(),
        &mut notes,
    );
    let map = load_map(
        &library,
        map,
        options.map_floor,
        options.map_uv.unwrap_or(0),
        &filter,
        connected,
        &mut notes,
    );
    if let Some(name) = planned_map
        && map.is_none()
    {
        eprintln!("promethee : --captures : carte « {name} » non chargée");
        for note in &notes {
            eprintln!("  {note}");
        }
        std::process::exit(2);
    }
    if let Some((scene, _)) = &map
        && scene.hidden_sheets > 0
    {
        notes.push(format!(
            "planches de décalques masquées : {} instance(s) (DataTool n'exporte pas le décalque choisi ; --map-hide none pour les voir)",
            scene.hidden_sheets
        ));
    }
    let backends = match choose_backends(&options, &config) {
        Ok(backends) => backends,
        Err(error) => {
            eprintln!("promethee : {error}");
            std::process::exit(2);
        }
    };
    let present_mode = settings::present_mode(config.graphics.vsync);

    let wgpu_settings = WgpuSettings {
        backends: Some(backends),
        ..default()
    };

    let mut app = App::new();
    // Une panne d'un système (sortie audio absente, par exemple) s'écrit dans le
    // journal et n'arrête pas le jeu.
    app.set_error_handler(bevy::ecs::error::error);
    app.add_plugins(
        DefaultPlugins
            .set(WindowPlugin {
                primary_window: Some(Window {
                    title: "Prométhée".into(),
                    // Navigateur : dessine dans le <canvas id="promethee"> de web/index.html.
                    canvas: cfg!(target_arch = "wasm32").then(|| "#promethee".into()),
                    fit_canvas_to_parent: true,
                    present_mode,
                    resolution: window_resolution(fixed_size),
                    ..default()
                }),
                ..default()
            })
            .set(RenderPlugin {
                render_creation: wgpu_settings.clone().into(),
                ..default()
            })
            // Moteur de sprites 2D, amené par l'interface : rien ne s'en sert.
            .disable::<bevy::sprite::SpritePlugin>()
            .disable::<bevy::sprite_render::SpriteRenderPlugin>(),
    )
    .add_plugins(PrometheeRenderPlugin)
    .add_plugins(FrameLimitPlugin {
        max_fps: config.graphics.max_fps,
    })
    .insert_resource(StartupNotes(notes))
    .insert_resource(ContentLibrary(library))
    .add_systems(Startup, (log_startup_notes, spawn_camera));
    recovery::install(&mut app, wgpu_settings);
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(session) = session_config(&options, &config, hero) {
        app.add_plugins(network::NetworkPlugin { config: session });
    }
    app.add_plugins(sim::SimulationPlugin);
    if let Some((map, world)) = map {
        app.insert_resource(map);
        if let Some(world) = world {
            app.insert_resource(world);
        }
    }
    // Éclairage : soleil fixe en jeu, lumière liée à la caméra dans la
    // visionneuse.
    app.insert_resource(config.graphics.lighting(!options.orbit))
        .insert_resource(config.graphics.resolution())
        .insert_resource(config.graphics.clone())
        .insert_resource(config.audio);
    // Par défaut, on pilote son héros ; --orbit : simple visionneuse autour de lui.
    if options.orbit {
        if let Some(hero) = shown {
            app.add_plugins(viewer::ViewerPlugin { hero });
        }
    } else {
        // Modèle pas installé : le robot de secours, pour jouer quand même.
        let stand_in = || (!hero.is_empty() && !measuring).then(combat::robot);
        if let Some(hero) = shown.or_else(stand_in) {
            app.insert_resource(viewer::PreviewHero(hero));
        }
        app.add_plugins(sandbox::SandboxPlugin)
            .insert_resource(sandbox::Autopilot {
                turn: options.turn.unwrap_or(0.0).to_radians(),
                play: options.play,
            });
        app.world_mut().resource_mut::<sim::Game>().local.kit = kit;
        if let Some(mut menu) = app.world_mut().get_resource_mut::<menu::Menu>() {
            menu.open = options.menu;
        }
        if measuring {
            // Images comparables d'une version à l'autre : ni robots, ni
            // interface, et la caméra derrière le héros.
            app.insert_resource(sandbox::View {
                distance: 4.0,
                ..default()
            });
        } else {
            if !connected {
                app.insert_resource(combat::Offline::new(config.preview.bots));
            }
            app.insert_resource(sandbox::View {
                shoulder: 0.5,
                ..default()
            });
            app.insert_resource(sim::Animators::default());
            app.add_plugins(combat::HudPlugin)
                .add_plugins(sounds::SoundsPlugin);
            app.world_mut().resource_mut::<menu::Menu>().in_game = true;
        }
        #[cfg(not(target_arch = "wasm32"))]
        app.add_plugins(probes::ProbesPlugin);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(plan) = captures {
        app.add_plugins(captures::CapturePlugin { plan });
    }
    if config.debug.log_fps || options.fps {
        app.add_plugins(diagnostics::FpsLogPlugin)
            .insert_resource(client_render::RenderStatsLog(true));
    }
    app.run();
}

/// Taille de la fenêtre : celle de Bevy, ou une taille fixe en pixels réels
/// pour les captures (images comparables d'un écran à l'autre).
fn window_resolution(fixed: Option<(u32, u32)>) -> bevy::window::WindowResolution {
    fixed.map_or_else(default, |(width, height)| {
        bevy::window::WindowResolution::new(width, height).with_scale_factor_override(1.0)
    })
}

/// `--backend`, puis `WGPU_BACKEND`, puis le fichier, puis le défaut.
fn choose_backends(
    options: &cli::Options,
    config: &Config,
) -> Result<Backends, backend::UnknownBackend> {
    if let Some(choice) = options.backend {
        return Ok(choice.backends());
    }
    if let Some(backends) = Backends::from_env() {
        return Ok(backends);
    }
    Ok(match config.graphics.backend()? {
        Some(choice) => choice.backends(),
        None => backend::platform_default(),
    })
}

/// Vrai si le client se connectera à un serveur (jamais sur le web pour
/// l'instant).
fn is_connected(options: &cli::Options, config: &Config, hero: &str) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    return session_config(options, config, hero).is_some();
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (options, config, hero);
        false
    }
}

/// Runtime qu'ORPHEUS met en cache au premier lancement (`orpheus play` ou
/// `orpheus serve` avec `--game`) : `%LOCALAPPDATA%\ORPHEUS\runtime-104319`,
/// ou `$XDG_DATA_HOME/ORPHEUS/runtime-104319` (`~/.local/share` par défaut)
/// ailleurs. `None` s'il n'existe pas.
#[cfg(not(target_arch = "wasm32"))]
fn orpheus_cached_runtime() -> Option<std::path::PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from)?
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|home| std::path::Path::new(&home).join(".local/share"))
            })?
    };
    let runtime = base.join("ORPHEUS").join("runtime-104319");
    runtime.is_dir().then_some(runtime)
}

/// Réglages de connexion, ou `None` hors ligne. Problèmes signalés sur la console
/// (le journal n'existe pas encore).
#[cfg(not(target_arch = "wasm32"))]
fn session_config(
    options: &cli::Options,
    config: &Config,
    hero: &str,
) -> Option<network::SessionKind> {
    let address = options.connect.as_deref().unwrap_or(&config.server.address);
    if address.trim().is_empty() {
        return None;
    }
    let protocol = match options.protocol.as_deref().map(str::parse) {
        None => config.server.protocol,
        Some(Ok(protocol)) => protocol,
        Some(Err(error)) => {
            eprintln!("promethee : --protocol : {error}");
            return None;
        }
    };
    let name = options
        .name
        .clone()
        .unwrap_or_else(|| config.server.name.clone());
    if protocol == config::Protocol::Promethee {
        return Some(network::SessionKind::Native(
            client_net::native::NativeConfig {
                server: address.trim().to_owned(),
                name: if name.is_empty() {
                    "Joueur".into()
                } else {
                    name
                },
                hero: hero.to_owned(),
            },
        ));
    }
    let runtime = if let Some(dir) = &options.runtime {
        Some(std::path::PathBuf::from(dir))
    } else if config.server.runtime.as_os_str().is_empty() {
        std::env::var_os("ORPHEUS_RUNTIME_DIR")
            .map(std::path::PathBuf::from)
            .or_else(orpheus_cached_runtime)
    } else {
        Some(match config::exe_dir() {
            Some(base) if config.server.runtime.is_relative() => base.join(&config.server.runtime),
            _ => config.server.runtime.clone(),
        })
    };
    let Some(runtime) = runtime else {
        eprintln!(
            "promethee : connexion à {address} impossible sans runtime ORPHEUS \
             (--runtime, [server] runtime dans promethee.toml, ORPHEUS_RUNTIME_DIR, \
             ou celui qu'ORPHEUS met en cache : lance d'abord orpheus avec --game)"
        );
        return None;
    };
    Some(network::SessionKind::Orpheus(
        client_net::orpheus::session::SessionConfig {
            lobby: config::with_default_port(address),
            name,
            runtime,
            hero: hero.to_owned(),
        },
    ))
}

/// Lit `--map-hide` (« untextured » et des shaders) et `--map-overlay`
/// (des shaders, ou « none »).
fn map_filter(
    hide: Option<&str>,
    overlay: Option<&str>,
    notes: &mut Vec<String>,
) -> sim::MapFilter {
    let items = |spec: Option<&str>| -> Vec<String> {
        spec.unwrap_or("")
            .split(',')
            .map(str::trim)
            .filter(|i| !i.is_empty())
            .map(str::to_owned)
            .collect()
    };
    // Sans --map-hide : planches de décalques et volumes de collision masqués.
    let mut filter = sim::MapFilter {
        decal_sheets: hide.is_none(),
        volumes: hide.is_none(),
        ..Default::default()
    };
    for item in items(hide) {
        match (item.as_str(), shader_index(&item)) {
            ("untextured", _) => filter.untextured = true,
            ("decal-sheets", _) => filter.decal_sheets = true,
            ("volumes", _) => filter.volumes = true,
            ("none", _) => {}
            (_, Some(shader)) => filter.shaders.push(shader),
            _ => notes.push(format!("--map-hide : « {item} » ignoré")),
        }
    }
    filter.overlays = match overlay {
        None => sim::DEFAULT_OVERLAYS.to_vec(),
        Some(spec) => {
            let mut overlays = Vec::new();
            for item in items(Some(spec)) {
                match shader_index(&item) {
                    Some(shader) => overlays.push(shader),
                    None if item == "none" => {}
                    None => notes.push(format!("--map-overlay : « {item} » ignoré")),
                }
            }
            overlays
        }
    };
    let list: Vec<String> = filter.overlays.iter().map(|s| format!("0x{s:X}")).collect();
    notes.push(format!(
        "couches superposées (shaders) : {}",
        if list.is_empty() {
            "aucune".to_owned()
        } else {
            list.join(", ")
        }
    ));
    filter
}

/// Hauteur libre exigée au-dessus du sol d'apparition, en mètres.
const SPAWN_CLEARANCE: f32 = promethee_sim::collision::SPAWN_CLEARANCE;

/// Charge la carte `name` (vide : aucune) et l'aligne pour que le sol sous
/// l'origine (point d'apparition) soit à `y = 0`, le sol de la simulation.
fn load_map(
    library: &Library,
    name: &str,
    floor: Option<f32>,
    uv_set: u32,
    filter: &sim::MapFilter,
    connected: bool,
    notes: &mut Vec<String>,
) -> Option<(sim::MapScene, Option<sandbox::MapWorld>)> {
    if name.is_empty() {
        return None;
    }
    let Some(package) = library.of(Category::Map).find(|p| p.name == name) else {
        notes.push(format!(
            "carte « {name} » introuvable dans resources/maps/ : sol en damier"
        ));
        return None;
    };
    let path = package.file(model::MODEL_FILE);
    let scene = std::fs::read(&path)
        .map_err(|error| error.to_string())
        .and_then(|bytes| {
            model::load_glb_scene_with(&bytes, uv_set).map_err(|error| error.to_string())
        });
    match scene {
        Ok(scene) => {
            // Sol du point d'apparition : choisi parmi les surfaces sous
            // l'origine (voir SceneModel::spawn_floor), sauf --map-floor.
            let surfaces = scene.hits(0.0, 0.0);
            notes.push(format!(
                "surfaces à la verticale de l'origine (m, ↑ sol / ↓ plafond) : {}",
                if surfaces.is_empty() {
                    "aucune".to_owned()
                } else {
                    surfaces
                        .iter()
                        .map(|s| format!("{:.2}{}", s.y, if s.up { "↑" } else { "↓" }))
                        .collect::<Vec<_>>()
                        .join(" ")
                }
            ));
            // Géométrie de collision du paquet (cartes importées depuis
            // l'ajout de collision.bin) : pas encore utilisée par le
            // mouvement, vérifiée et résumée ici.
            let collision_path = package.file("collision.bin");
            let mut world = None;
            if collision_path.is_file() {
                match std::fs::read(&collision_path)
                    .map_err(|e| e.to_string())
                    .and_then(|b| {
                        promethee_sim::collision::CollisionMesh::from_bytes(&b)
                            .map_err(|e| e.to_string())
                    }) {
                    Ok(collision) => {
                        notes.push(format!(
                            "collision : {} triangles, hiérarchie de profondeur {}",
                            collision.triangles().len(),
                            collision.depth()
                        ));
                        world = Some(std::sync::Arc::new(collision));
                    }
                    Err(error) => {
                        notes.push(format!("{} illisible : {error}", collision_path.display()))
                    }
                }
            } else {
                notes.push("collision : absente du paquet (carte à réimporter)".to_owned());
            }
            let ground = floor.or_else(|| scene.spawn_floor(0.0, 0.0, SPAWN_CLEARANCE));
            // Diagnostic : surfaces presque confondues sous l'origine, avec
            // le modèle, la partie et le matériau de chacune.
            for pair in surfaces.windows(2) {
                if pair[1].y - pair[0].y < 0.02 {
                    let describe = |s: &model::Surface| {
                        let look = &scene.looks[scene.instances[s.instance].0];
                        let material = look
                            .materials
                            .get(s.part)
                            .copied()
                            .flatten()
                            .and_then(|m| scene.materials.get(m));
                        format!(
                            "instance {} « {} » partie {} matériau « {} » shader {}{}",
                            s.instance,
                            look.name,
                            s.part,
                            material.map_or("aucun", |m| m.name.as_str()),
                            material
                                .and_then(|m| m.shader)
                                .map_or("?".to_owned(), |s| format!("0x{s:X}")),
                            if material.is_some_and(|m| m.base_color.is_some()) {
                                " texturé"
                            } else {
                                ""
                            },
                        )
                    };
                    notes.push(format!(
                        "surfaces confondues à {:.3} m et {:.3} m : {} / {}",
                        pair[0].y,
                        pair[1].y,
                        describe(&pair[0]),
                        describe(&pair[1])
                    ));
                }
            }
            let textured = scene
                .materials
                .iter()
                .filter(|m| m.base_color.is_some())
                .count();
            notes.push(format!(
                "carte affichée : {name} ({} modèles, {} habillages, {} instances, {} sommets ; \
                 {} matériaux dont {textured} texturés, {} textures, {} illisibles), {}",
                scene.meshes.len(),
                scene.looks.len(),
                scene.instances.len(),
                scene.vertex_count(),
                scene.materials.len(),
                scene.textures.len(),
                scene.skipped_textures,
                match ground {
                    Some(y) if floor.is_some() => format!("sol imposé à {y:.2} m"),
                    Some(y) => format!("sol choisi à {y:.2} m"),
                    None => "pas de sol sous l'origine : carte laissée telle quelle".to_owned(),
                }
            ));
            notes.push(format!(
                "coordonnées de texture : jeu {uv_set} ({} primitive(s) sur la carte ont un jeu 1)",
                scene.second_uv_set
            ));
            // Parties sans texture de couleur, par shader du jeu : pour
            // repérer ce qu'il faudra rendre autrement (décalques, terrain…).
            let mut untextured = std::collections::BTreeMap::<String, usize>::new();
            for (look, _) in &scene.instances {
                for material in &scene.looks[*look].materials {
                    let key = match material.and_then(|m| scene.materials.get(m)) {
                        Some(m) if m.base_color.is_some() => continue,
                        Some(m) => m.shader.map_or("?".to_owned(), |s| format!("0x{s:X}")),
                        None => "sans matériau".to_owned(),
                    };
                    *untextured.entry(key).or_default() += 1;
                }
            }
            if !untextured.is_empty() {
                notes.push(format!(
                    "parties sans texture de couleur, par shader : {}",
                    untextured
                        .iter()
                        .map(|(k, n)| format!("{k} ×{n}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            // Hors ligne avec la collision : la carte reste dans son repère
            // et le joueur apparaît sur le sol choisi, puis marche dans la
            // géométrie. En ligne, le serveur (bouchon) ne connaît pas encore
            // la carte : sol plat à 0, carte décalée pour s'y aligner.
            match world {
                Some(world) => {
                    let spawn = ground.unwrap_or(0.0);
                    let checksum = world.checksum();
                    let flat_offset = -ground.unwrap_or(0.0);
                    notes.push(if connected {
                        format!(
                            "en ligne : collision de la carte (empreinte {checksum:016X}) utilisée si \
                             le serveur annonce la même, sinon sol plat"
                        )
                    } else {
                        format!("déplacements dans la géométrie de la carte, apparition à {spawn:.2} m")
                    });
                    // Robots et départ de la carte, si l'importeur les a lus.
                    let range = match RangeFile::load(&package.file("")) {
                        Ok(range) => range,
                        Err(error) => {
                            warn!("range.json ignoré : {error}");
                            None
                        }
                    };
                    let start = range.as_ref().and_then(|range| range.start);
                    let start = start.map_or(([0.0, spawn, 0.0], 0.0), |start| {
                        // Un peu au-dessus : il se pose tout seul.
                        let [x, y, z] = start.position;
                        ([x, y + 0.1, z], start.yaw)
                    });
                    Some((
                        // En ligne, sol plat jusqu'à ce que le serveur annonce sa géométrie.
                        sim::MapScene::new(
                            scene,
                            if connected { flat_offset } else { 0.0 },
                            filter,
                        ),
                        Some(sandbox::MapWorld {
                            mesh: world,
                            spawn: start.0,
                            yaw: start.1,
                            range: range.map(std::sync::Arc::new),
                            checksum,
                            flat_offset,
                            online: connected,
                        }),
                    ))
                }
                None => Some((
                    sim::MapScene::new(scene, -ground.unwrap_or(0.0), filter),
                    None,
                )),
            }
        }
        Err(error) => {
            notes.push(format!("{} illisible : {error}", path.display()));
            None
        }
    }
}

/// Charge le modèle du héros `name` (vide : aucun). Un héros absent ou
/// illisible est signalé ; le jeu affiche alors le robot de secours.
/// Ce que sait faire le héros : les capacités extraites que contient son
/// paquet, sinon les valeurs de Prométhée.
fn hero_kit(
    library: &Library,
    name: &str,
    notes: &mut Vec<String>,
) -> std::sync::Arc<promethee_sim::heroes::Kit> {
    let package = library.of(Category::Hero).find(|p| p.name == name);
    let folder = package.map(|p| p.dir.clone()).unwrap_or_default();
    let (kit, problem) = promethee_kits::load(&folder, name);
    if let Some(problem) = problem {
        notes.push(format!(
            "héros « {name} », {} : {problem}",
            promethee_kits::FILE
        ));
    }
    kit
}

fn load_hero(library: &Library, name: &str, notes: &mut Vec<String>) -> Option<sim::HeroModel> {
    if name.is_empty() {
        return None;
    }
    let Some(package) = library.of(Category::Hero).find(|p| p.name == name) else {
        notes.push(format!(
            "héros « {name} » introuvable dans resources/heroes/ : modèle de secours"
        ));
        return None;
    };
    match sim::HeroModel::load(package) {
        Ok(hero) => {
            notes.push(format!(
                "héros affiché : {name} ({} sommets, {} triangles, {} partie(s) texturée(s) sur {})",
                hero.mesh.vertices.len(),
                hero.mesh.indices.len() / 3,
                hero.textured_parts(),
                hero.mesh.parts.len(),
            ));
            Some(hero)
        }
        Err(error) => {
            notes.push(format!("héros « {name} » illisible : {error}"));
            None
        }
    }
}

fn log_startup_notes(notes: Res<StartupNotes>) {
    for note in &notes.0 {
        info!("{note}");
    }
}

/// Caméra 2D : elle porte la vue dans laquelle dessinent nos passes Slang
/// (triangle ou modèle) ; la projection du modèle est calculée par sa passe.
fn spawn_camera(mut commands: Commands) {
    commands.spawn(Camera2d);
}
