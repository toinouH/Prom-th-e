// SPDX-License-Identifier: MIT
//! Rendu de Prométhée.
//!
//! Bevy fournit l'ECS, les assets et la fenêtre ; tout le rendu du jeu est un
//! graphe maison dont les shaders sont écrits en Slang (`client-shaders`).
//! Ce crate en est le socle : choix du backend, niveau de qualité,
//! enregistrement des shaders compilés et premières passes de rendu.

pub mod backend;
pub mod lamps;
pub mod lighting;
pub mod model;
pub mod quality;
pub mod recovery;
pub mod resolution;
pub mod sky;
mod textures;
pub mod triangle;

use std::collections::HashMap;

use bevy::core_pipeline::Core2d;
use bevy::ecs::schedule::{ScheduleLabel, SingleThreadedExecutor};
use bevy::prelude::*;
#[cfg(any(windows, target_os = "linux"))]
use bevy::render::RenderSystems;
use bevy::render::renderer::{RenderAdapter, RenderGraph};
use bevy::render::{Render, RenderApp, RenderStartup};
use bevy::shader::Shader;
use client_shaders::{MODEL, SHADOW, TRIANGLE, UPSCALE};

pub use backend::GraphicsBackend;
pub use lamps::{LampFrame, LampMaps, LampShadows};
pub use lighting::{Lighting, LightingLevel, MapLight, Reflections, ShadowQuality, Sun};
pub use model::{
    DecalLift, ModelCamera, ModelInstance, ModelScene, PartMaterial, Pose, RenderPending,
    RenderStatsLog, Shown, TranslucentOpacity,
};
pub use quality::{GpuCapabilities, QualityTier};
pub use resolution::Resolution;
pub use sky::{SkyGrid, SkyProbes};
pub use triangle::TriangleTint;

/// Niveau de qualité choisi par le joueur (avant plafonnement par le GPU).
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RequestedQuality(pub QualityTier);

/// Niveau effectivement utilisé, une fois le GPU connu.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveQuality {
    pub tier: QualityTier,
    pub capabilities: GpuCapabilities,
}

/// Shaders Slang enregistrés comme assets Bevy, par nom de fichier.
#[derive(Resource, Clone, Default)]
pub struct SlangShaders {
    pub handles: HashMap<&'static str, Handle<Shader>>,
}

/// Socle du rendu : à ajouter après `DefaultPlugins` (ou le `RenderPlugin`).
pub struct PrometheeRenderPlugin;

impl Plugin for PrometheeRenderPlugin {
    fn build(&self, app: &mut App) {
        // L'adaptateur graphique n'existe pas forcément au `Startup` (création
        // asynchrone) : on choisit le niveau dès qu'il apparaît, une seule fois.
        app.init_resource::<RequestedQuality>().add_systems(
            Update,
            select_quality
                .run_if(resource_exists::<RenderAdapter>)
                .run_if(not(resource_exists::<ActiveQuality>)),
        );

        let Some(shaders) = register_slang_shaders(app) else {
            warn!("pas d'assets Shader (rendu désactivé ?) : passes Slang non installées");
            return;
        };
        // Le modèle d'abord : le triangle s'efface quand un modèle est affiché.
        model::build(
            app,
            shaders.handles[MODEL.name].clone(),
            shaders.handles[SHADOW.name].clone(),
            shaders.handles[UPSCALE.name].clone(),
        );
        triangle::build(app, shaders.handles[TRIANGLE.name].clone());
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app.add_systems(RenderStartup, render_on_one_thread);
            #[cfg(any(windows, target_os = "linux"))]
            render_app.add_systems(
                Render,
                (
                    gl_context::keep.before(RenderSystems::ExtractCommands),
                    gl_context::release.after(RenderSystems::PostCleanup),
                ),
            );
        }
        app.insert_resource(shaders);
    }
}

/// OpenGL : le contexte reste pris pendant toute une image, au
/// lieu d'être rendu et repris à chaque appel (voir third_party/wgpu-hal).
#[cfg(any(windows, target_os = "linux"))]
mod gl_context {
    use bevy::prelude::*;
    use bevy::render::renderer::RenderAdapter;
    use wgpu::hal::gles;

    pub fn keep(adapter: Res<RenderAdapter>) {
        if adapter.get_info().backend == wgpu::Backend::Gl {
            gles::keep_current(true);
        }
    }

    /// Fin d'une image ; avec `--fps`, écrit chaque seconde ce que coûtent les
    /// changements de contexte.
    pub fn release(
        log: Res<crate::model::RenderStatsLog>,
        adapter: Res<RenderAdapter>,
        mut started: Local<Option<std::time::Instant>>,
        mut frames: Local<u32>,
    ) {
        gles::keep_current(false);
        if !log.0 || adapter.get_info().backend != wgpu::Backend::Gl {
            return;
        }
        *frames += 1;
        let start = started.get_or_insert_with(std::time::Instant::now);
        if start.elapsed().as_secs() >= 1 {
            let (locks, switches, time) = gles::context_stats();
            let count = f64::from(*frames);
            info!(
                "contexte OpenGL, par image : {:.1} prises, {:.1} changements, {:.3} ms",
                locks as f64 / count,
                switches as f64 / count,
                time.as_secs_f64() * 1000.0 / count
            );
            *started = None;
            *frames = 0;
        }
    }
}

/// OpenGL : un seul fil prépare et encode le rendu.
///
/// wgpu rend le contexte GL à chaque appel ; le reprendre depuis un autre fil
/// coûte bien plus que le travail lui-même (de l'ordre de la milliseconde par
/// envoi de données). Les autres backends gardent leurs fils parallèles.
fn render_on_one_thread(adapter: Res<RenderAdapter>, mut schedules: ResMut<Schedules>) {
    if adapter.get_info().backend != wgpu::Backend::Gl {
        return;
    }
    let mut changed = 0;
    for label in [Render.intern(), RenderGraph.intern(), Core2d.intern()] {
        if let Some(schedule) = schedules.get_mut(label) {
            schedule.set_executor(SingleThreadedExecutor::new());
            changed += 1;
        }
    }
    info!("OpenGL : rendu sur un seul fil ({changed} étapes sur 3)");
}

/// Enregistre chaque shader compilé comme asset : SPIR-V sur le bureau,
/// WGSL dans le navigateur. Fait au `build` du plugin pour que le monde de
/// rendu connaisse les handles dès son démarrage.
fn register_slang_shaders(app: &mut App) -> Option<SlangShaders> {
    let mut assets = app.world_mut().get_resource_mut::<Assets<Shader>>()?;
    let mut registry = SlangShaders::default();
    for compiled in client_shaders::ALL {
        let path = format!("slang://{}.slang", compiled.name);
        let shader = if cfg!(target_arch = "wasm32") {
            Shader::from_wgsl(compiled.wgsl, path)
        } else {
            Shader::from_spirv(compiled.spirv, path)
        };
        registry.handles.insert(compiled.name, assets.add(shader));
    }
    info!("{} shader(s) Slang enregistré(s)", registry.handles.len());
    Some(registry)
}

fn select_quality(
    mut commands: Commands,
    requested: Res<RequestedQuality>,
    adapter: Res<RenderAdapter>,
) {
    let capabilities = GpuCapabilities::from_wgpu(
        adapter.get_downlevel_capabilities().flags,
        &adapter.limits(),
    );
    let tier = capabilities.effective_tier(requested.0);
    let info = adapter.get_info();
    // Les navigateurs cachent le nom du GPU (protection contre le pistage).
    let name = if info.name.is_empty() {
        "inconnu"
    } else {
        info.name.as_str()
    };
    info!(
        "GPU : {name} ({:?}) — qualité demandée {:?}, utilisée {:?}",
        info.backend, requested.0, tier
    );
    commands.insert_resource(ActiveQuality { tier, capabilities });
}
