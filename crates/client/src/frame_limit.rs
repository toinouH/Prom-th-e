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
use bevy::window::{Monitor, OnMonitor, PrimaryWindow};
use bevy::winit::{UpdateMode, WinitSettings};

use crate::config::Graphics;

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
        })
        .add_systems(Update, pace);
        if self.max_fps > 0 {
            info!("images par seconde limitées à {}", self.max_fps);
        }
    }
}

/// Limite à appliquer quand l'écran se rafraîchit à `refresh` Hz.
///
/// Avec la synchro verticale, l'écran cadence déjà. Une limite égale ou plus
/// haute n'apporte rien et gêne : 240 images/s sur un écran à 239,76 Hz font
/// deux horloges qui dérivent l'une contre l'autre, et des images sautées.
fn useful(max_fps: u32, vsync: bool, refresh: Option<f32>) -> u32 {
    let paced = vsync && refresh.is_some_and(|refresh| max_fps as f32 >= refresh * 0.98);
    if paced { 0 } else { max_fps }
}

/// Suit les réglages et l'écran où se trouve la fenêtre.
fn pace(
    graphics: Res<Graphics>,
    windows: Query<Option<&OnMonitor>, With<PrimaryWindow>>,
    monitors: Query<&Monitor>,
    mut settings: ResMut<WinitSettings>,
) {
    let monitor = windows.iter().flatten().next();
    let refresh = monitor
        .and_then(|on| monitors.get(on.0).ok()?.refresh_rate_millihertz)
        .map(|rate| rate as f32 / 1000.0);
    let focused = update_mode(useful(graphics.max_fps, graphics.vsync, refresh));
    // Cachée, une fenêtre n'attend plus l'écran : la limite y reste.
    let unfocused = update_mode(graphics.max_fps);
    if settings.focused_mode != focused || settings.unfocused_mode != unfocused {
        settings.focused_mode = focused;
        settings.unfocused_mode = unfocused;
        if let (UpdateMode::Continuous, Some(refresh)) = (focused, refresh) {
            info!("images cadencées par l'écran ({refresh:.1} Hz), sans autre limite");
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

    /// La synchro verticale suffit, sauf pour une limite plus basse que
    /// l'écran ; sans elle, ou sans connaître l'écran, la limite tient.
    #[test]
    fn vsync_replaces_a_limit_above_the_screen() {
        assert_eq!(useful(240, true, Some(239.76)), 0);
        assert_eq!(useful(60, true, Some(59.94)), 0);
        assert_eq!(useful(120, true, Some(239.76)), 120);
        assert_eq!(useful(240, false, Some(239.76)), 240);
        assert_eq!(useful(240, true, None), 240);
        assert_eq!(useful(0, false, None), 0);
    }
}
