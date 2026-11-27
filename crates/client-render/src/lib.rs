//! Rendu de Prométhée.
//!
//! Bevy fournit l'ECS, les assets et la fenêtre ; tout le rendu du jeu est un
//! graphe maison dont les shaders sont écrits en Slang (`client-shaders`).
//! Ce crate en est pour l'instant le socle : choix du backend, niveau de
//! qualité et enregistrement des shaders compilés.

pub mod backend;
pub mod quality;

use std::collections::HashMap;

use bevy::prelude::*;
use bevy::render::renderer::RenderAdapter;
use bevy::shader::Shader;

pub use backend::GraphicsBackend;
pub use quality::{GpuCapabilities, QualityTier};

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
#[derive(Resource, Default)]
pub struct SlangShaders {
    pub handles: HashMap<&'static str, Handle<Shader>>,
}

/// Socle du rendu : à ajouter après `DefaultPlugins` (ou le `RenderPlugin`).
pub struct PrometheeRenderPlugin;

impl Plugin for PrometheeRenderPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<RequestedQuality>()
            .init_resource::<SlangShaders>()
            .add_systems(Startup, (register_slang_shaders, select_quality));
    }
}

fn register_slang_shaders(mut shaders: ResMut<Assets<Shader>>, mut registry: ResMut<SlangShaders>) {
    for compiled in client_shaders::ALL {
        let path = format!("slang://{}.slang", compiled.name);
        let shader = if cfg!(target_arch = "wasm32") {
            Shader::from_wgsl(compiled.wgsl, path)
        } else {
            Shader::from_spirv(compiled.spirv, path)
        };
        registry.handles.insert(compiled.name, shaders.add(shader));
    }
    info!("{} shader(s) Slang enregistré(s)", registry.handles.len());
}

fn select_quality(
    mut commands: Commands,
    requested: Res<RequestedQuality>,
    adapter: Option<Res<RenderAdapter>>,
) {
    let Some(adapter) = adapter else {
        warn!("aucun adaptateur graphique : niveau de qualité non déterminé");
        return;
    };
    let capabilities = GpuCapabilities::from_wgpu(
        adapter.get_downlevel_capabilities().flags,
        &adapter.limits(),
    );
    let tier = capabilities.effective_tier(requested.0);
    let info = adapter.get_info();
    info!(
        "GPU : {} ({:?}) — qualité demandée {:?}, utilisée {:?}",
        info.name, info.backend, requested.0, tier
    );
    commands.insert_resource(ActiveQuality { tier, capabilities });
}
