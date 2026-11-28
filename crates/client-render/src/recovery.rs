// SPDX-License-Identifier: MIT
//! Reprise du rendu après une erreur de surface (fenêtre redimensionnée…).
//!
//! Par défaut, Bevy quitte le jeu à la moindre erreur wgpu. Sous DX12, le
//! redimensionnement de la fenêtre peut échouer (`ResizeBuffers failed`,
//! « window is in use ») quand une référence au swapchain traîne encore ; voir
//! aussi bevyengine/bevy#25740. Pour une erreur de surface, on recrée plutôt
//! le périphérique de rendu et la surface, avec les mêmes réglages : c'est
//! un à-coup d'une fraction de seconde au lieu d'un plantage. Les autres
//! erreurs, et des erreurs de surface en rafale, quittent toujours le jeu.
//!
//! Par précaution, on lâche aussi les `ViewTarget` de la frame précédente
//! avant que Bevy reconfigure une surface redimensionnée : elles gardent une
//! vue sur l'ancienne image du swapchain jusqu'à leur remplacement.

use std::time::{Duration, Instant};

use bevy::app::AppExit;
use bevy::prelude::*;
use bevy::render::error_handler::{RenderError, RenderErrorHandler, RenderErrorPolicy};
use bevy::render::settings::{RenderCreation, WgpuSettings};
use bevy::render::view::ViewTarget;
use bevy::render::view::window::{ExtractedWindow, prepare_windows};
use bevy::render::{Render, RenderApp, RenderSystems};

/// Reprises autorisées dans [`RECOVERY_WINDOW`] avant d'abandonner.
pub const MAX_RECOVERIES: usize = 5;
/// Fenêtre de temps du compteur de reprises.
pub const RECOVERY_WINDOW: Duration = Duration::from_secs(60);

/// Réglages wgpu à réutiliser pour recréer le rendu, et historique des reprises.
#[derive(Resource)]
pub struct RenderRecovery {
    pub settings: WgpuSettings,
    recent: Vec<Instant>,
}

impl RenderRecovery {
    pub fn new(settings: WgpuSettings) -> Self {
        Self {
            settings,
            recent: Vec::new(),
        }
    }

    /// Enregistre une reprise ; `false` si elles sont trop rapprochées.
    fn allow(&mut self, now: Instant) -> bool {
        self.recent
            .retain(|at| now.saturating_duration_since(*at) < RECOVERY_WINDOW);
        if self.recent.len() >= MAX_RECOVERIES {
            return false;
        }
        self.recent.push(now);
        true
    }
}

/// Installe la reprise. `settings` doit être ceux passés au `RenderPlugin`.
pub fn install(app: &mut App, settings: WgpuSettings) {
    app.insert_resource(RenderRecovery::new(settings))
        .insert_resource(RenderErrorHandler(handle_render_error));
    if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
        render_app.add_systems(
            Render,
            release_stale_view_targets
                .in_set(RenderSystems::PrepareViews)
                .before(prepare_windows),
        );
    }
}

/// L'erreur vient-elle de la surface (swapchain) plutôt que de nos passes ?
pub fn is_surface_error(description: &str) -> bool {
    let text = description.to_lowercase();
    text.contains("window is in use") || text.contains("surface") || text.contains("swapchain")
}

fn handle_render_error(
    error: &RenderError,
    main_world: &mut World,
    _render_world: &mut World,
) -> RenderErrorPolicy {
    let recoverable = is_surface_error(&error.description);
    if recoverable
        && let Some(mut recovery) = main_world.get_resource_mut::<RenderRecovery>()
        && recovery.allow(Instant::now())
    {
        warn!(
            "erreur de surface ({:?}) : le rendu est recréé. Détail : {}",
            error.ty, error.description
        );
        return RenderErrorPolicy::Recover(RenderCreation::Automatic(Box::new(
            recovery.settings.clone(),
        )));
    }
    if recoverable {
        error!("erreurs de surface répétées : abandon");
    }
    error!(
        "arrêt sur erreur de rendu {:?} : {}",
        error.ty, error.description
    );
    main_world.write_message(AppExit::error());
    RenderErrorPolicy::StopRendering
}

/// Avant de reconfigurer une surface redimensionnée, retire les `ViewTarget`
/// de la frame précédente (elles sont recréées juste après).
fn release_stale_view_targets(
    mut commands: Commands,
    windows: Query<&ExtractedWindow>,
    views: Query<Entity, With<ViewTarget>>,
) {
    if !windows
        .iter()
        .any(|window| window.size_changed || window.present_mode_changed)
    {
        return;
    }
    for entity in &views {
        commands.entity(entity).remove::<ViewTarget>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_surface_errors() {
        assert!(is_surface_error(
            "Validation Error\n\nCaused by:\n  Surface configuration failed: window is in use"
        ));
        assert!(is_surface_error("Swapchain cannot be resized"));
        assert!(!is_surface_error(
            "Buffer usage MAP_READ | STORAGE is invalid"
        ));
    }

    #[test]
    fn limits_recoveries_in_a_burst() {
        let mut recovery = RenderRecovery::new(WgpuSettings::default());
        let start = Instant::now();
        for i in 0..MAX_RECOVERIES {
            assert!(recovery.allow(start + Duration::from_secs(i as u64)));
        }
        assert!(!recovery.allow(start + Duration::from_secs(10)));
        // Une fois la fenêtre passée, les anciennes reprises ne comptent plus.
        assert!(recovery.allow(start + RECOVERY_WINDOW + Duration::from_secs(5)));
    }
}
