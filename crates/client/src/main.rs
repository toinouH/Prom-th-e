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
mod frame_limit;

use bevy::prelude::*;
use bevy::render::RenderPlugin;
use bevy::render::settings::{Backends, WgpuSettings};
use bevy::window::PresentMode;
use client_render::{PrometheeRenderPlugin, backend};

use config::Config;
use frame_limit::FrameLimitPlugin;

/// Messages de chargement de la configuration, journalisés au démarrage
/// (le journal n'existe pas encore quand on lit le fichier).
#[derive(Resource)]
struct ConfigNotes(Vec<String>);

fn main() {
    let (config, notes) = if cfg!(target_arch = "wasm32") {
        (Config::default(), Vec::new())
    } else {
        config::load(config::path().as_deref())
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

    App::new()
        .add_plugins(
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
        .insert_resource(ConfigNotes(notes))
        .add_systems(Startup, (log_config_notes, spawn_camera))
        .run();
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

fn log_config_notes(notes: Res<ConfigNotes>) {
    for note in &notes.0 {
        info!("{note}");
    }
}

/// Caméra 2D : elle porte la vue dans laquelle la passe du triangle dessine.
fn spawn_camera(mut commands: Commands) {
    commands.spawn(Camera2d);
}
