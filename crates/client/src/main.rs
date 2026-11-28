//! Point d'entrée du client Prométhée.
//!
//! Usage : `promethee [--backend dx12|vulkan|metal|gl|webgpu]`
//! Sans `--backend`, le défaut de la plateforme s'applique (voir
//! `client_render::backend`), sauf si `WGPU_BACKEND` est défini.

use bevy::prelude::*;
use bevy::render::RenderPlugin;
use bevy::render::settings::{Backends, WgpuSettings};
use client_render::{PrometheeRenderPlugin, backend};

fn main() {
    let backends = match backend::from_args(std::env::args().skip(1)) {
        Ok(Some(choice)) => choice.backends(),
        Ok(None) => Backends::from_env().unwrap_or_else(backend::platform_default),
        Err(error) => {
            eprintln!("promethee : {error}");
            std::process::exit(2);
        }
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
        .add_systems(Startup, spawn_camera)
        .run();
}

/// Caméra 2D : elle porte la vue dans laquelle la passe du triangle dessine.
fn spawn_camera(mut commands: Commands) {
    commands.spawn(Camera2d);
}
