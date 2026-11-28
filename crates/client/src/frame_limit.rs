// SPDX-License-Identifier: MIT
//! Limiteur d'images par seconde.
//!
//! La cadence est confiée à la boucle d'événements de winit, en mode
//! « réactif » : entre deux frames, la boucle *attend* l'échéance suivante
//! au lieu de dormir. Les événements du système (déplacement ou
//! redimensionnement de la fenêtre, entrées) restent donc traités pendant
//! l'attente, ce qu'un `thread::sleep` sur le thread principal empêchait et
//! qui faisait saccader le déplacement de la fenêtre sous Windows.
//!
//! Les événements ne déclenchent pas de frame supplémentaire : seule
//! l'échéance en déclenche une, la limite est donc tenue même quand la
//! souris bouge. Avec le rendu en pipeline de Bevy, cadencer le monde
//! principal cadence aussi le rendu.
//!
//! Dans le navigateur, c'est `requestAnimationFrame` qui cadence : le
//! limiteur n'y fait rien.

use std::time::Duration;

use bevy::prelude::*;
use bevy::winit::{UpdateMode, WinitSettings};

/// Durée d'une frame pour une limite donnée ; `None` si pas de limite.
pub fn period(max_fps: u32) -> Option<Duration> {
    (max_fps > 0).then(|| Duration::from_secs(1) / max_fps)
}

/// Mode de mise à jour de la boucle d'événements pour une limite donnée.
pub fn update_mode(max_fps: u32) -> UpdateMode {
    match period(max_fps) {
        Some(wait) => UpdateMode::Reactive {
            wait,
            react_to_device_events: false,
            react_to_user_events: false,
            react_to_window_events: false,
        },
        None => UpdateMode::Continuous,
    }
}

/// Limite le jeu à `max_fps` images par seconde (0 = pas de limite).
pub struct FrameLimitPlugin {
    pub max_fps: u32,
}

impl Plugin for FrameLimitPlugin {
    fn build(&self, app: &mut App) {
        if cfg!(target_arch = "wasm32") {
            return;
        }
        let mode = update_mode(self.max_fps);
        app.insert_resource(WinitSettings {
            focused_mode: mode,
            unfocused_mode: mode,
        });
        if self.max_fps > 0 {
            info!("images par seconde limitées à {}", self.max_fps);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn period_from_fps() {
        assert_eq!(period(0), None);
        assert_eq!(period(60), Some(Duration::from_nanos(16_666_666)));
        assert_eq!(period(1), Some(Duration::from_secs(1)));
    }

    #[test]
    fn limited_mode_only_wakes_on_the_deadline() {
        match update_mode(144) {
            UpdateMode::Reactive {
                wait,
                react_to_device_events,
                react_to_user_events,
                react_to_window_events,
            } => {
                assert_eq!(wait, Duration::from_secs(1) / 144);
                assert!(
                    !react_to_device_events && !react_to_user_events && !react_to_window_events
                );
            }
            UpdateMode::Continuous => panic!("une limite doit donner le mode réactif"),
        }
        assert!(matches!(update_mode(0), UpdateMode::Continuous));
    }
}
