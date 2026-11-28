// SPDX-License-Identifier: MIT
//! Point d'entrée du client Prométhée.
//!
//! Usage : `promethee [--backend dx12|vulkan|metal|gl|webgpu]`
//!
//! Les réglages viennent de `promethee.toml`, à côté de l'exécutable (voir
//! [`config`]). Pour le backend, l'ordre de priorité est : `--backend`, puis
//! la variable `WGPU_BACKEND`, puis le fichier, puis le défaut de la
//! plateforme (voir `client_render::backend`).

mod config;
mod diagnostics;
mod frame_limit;

use bevy::prelude::*;
use bevy::render::RenderPlugin;
use bevy::render::settings::{Backends, WgpuSettings};
use bevy::window::PresentMode;
use client_assets::library::{self, Category, Library};
use client_render::{PrometheeRenderPlugin, backend};

use config::Config;
use frame_limit::FrameLimitPlugin;

/// Messages de démarrage (configuration, contenu), journalisés une fois le
/// journal prêt : il n'existe pas encore quand on lit les fichiers.
#[derive(Resource)]
struct StartupNotes(Vec<String>);

/// Contenu installé dans `resources/`, validé au démarrage.
#[derive(Resource, Default)]
pub struct ContentLibrary(pub Library);

fn main() {
    let (config, mut notes) = if cfg!(target_arch = "wasm32") {
        (Config::default(), Vec::new())
    } else {
        config::load(config::path().as_deref())
    };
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
    let backends = match choose_backends(&config) {
        Ok(backends) => backends,
        Err(error) => {
            eprintln!("promethee : {error}");
            std::process::exit(2);
        }
    };
    let present_mode = if config.graphics.vsync {
        PresentMode::AutoVsync
    } else {
        PresentMode::AutoNoVsync
    };

    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .set(WindowPlugin {
                primary_window: Some(Window {
                    title: "Prométhée".into(),
                    // Navigateur : dessine dans le <canvas id="promethee"> de web/index.html.
                    canvas: cfg!(target_arch = "wasm32").then(|| "#promethee".into()),
                    fit_canvas_to_parent: true,
                    present_mode,
                    ..default()
                }),
                ..default()
            })
            .set(RenderPlugin {
                render_creation: WgpuSettings {
                    backends: Some(backends),
                    ..default()
                }
                .into(),
                ..default()
            }),
    )
    .add_plugins(PrometheeRenderPlugin)
    .add_plugins(FrameLimitPlugin {
        max_fps: config.graphics.max_fps,
    })
    .insert_resource(StartupNotes(notes))
    .insert_resource(ContentLibrary(library))
    .add_systems(Startup, (log_startup_notes, spawn_camera));
    if config.debug.log_fps || std::env::args().any(|arg| arg == "--fps") {
        app.add_plugins(diagnostics::FpsLogPlugin);
    }
    app.run();
}

/// `--backend`, puis `WGPU_BACKEND`, puis le fichier, puis le défaut.
fn choose_backends(config: &Config) -> Result<Backends, backend::UnknownBackend> {
    if let Some(choice) = backend::from_args(std::env::args().skip(1))? {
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

fn log_startup_notes(notes: Res<StartupNotes>) {
    for note in &notes.0 {
        info!("{note}");
    }
}

/// Caméra 2D : elle porte la vue dans laquelle la passe du triangle dessine.
fn spawn_camera(mut commands: Commands) {
    commands.spawn(Camera2d);
}
