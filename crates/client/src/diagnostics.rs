// SPDX-License-Identifier: MIT
//! Compteur d'images par seconde dans le journal (`[debug] log_fps`).
//!
//! Chaque seconde, une ligne donne le nombre d'images réellement produites
//! et la plus longue frame. Sert à vérifier le limiteur, par exemple pendant
//! un déplacement de fenêtre.

use std::time::{Duration, Instant};

use bevy::prelude::*;

/// Fenêtre de mesure.
const WINDOW: Duration = Duration::from_secs(1);

/// Statistiques d'une fenêtre de mesure.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub frames: u32,
    pub fps: f64,
    pub longest: Duration,
}

/// Accumule les frames et produit un échantillon à chaque fenêtre écoulée.
#[derive(Resource)]
pub struct FpsCounter {
    started: Instant,
    last: Instant,
    frames: u32,
    longest: Duration,
}

impl FpsCounter {
    pub fn new(now: Instant) -> Self {
        Self {
            started: now,
            last: now,
            frames: 0,
            longest: Duration::ZERO,
        }
    }

    /// Compte une frame finie à `now` ; renvoie un échantillon si la
    /// fenêtre de mesure est écoulée.
    pub fn tick(&mut self, now: Instant) -> Option<Sample> {
        self.frames += 1;
        self.longest = self.longest.max(now - self.last);
        self.last = now;
        let elapsed = now - self.started;
        if elapsed < WINDOW {
            return None;
        }
        let sample = Sample {
            frames: self.frames,
            fps: f64::from(self.frames) / elapsed.as_secs_f64(),
            longest: self.longest,
        };
        self.started = now;
        self.frames = 0;
        self.longest = Duration::ZERO;
        Some(sample)
    }
}

/// Active le compteur.
pub struct FpsLogPlugin;

impl Plugin for FpsLogPlugin {
    fn build(&self, app: &mut App) {
        if cfg!(target_arch = "wasm32") {
            // Pas d'horloge `Instant` dans le navigateur ; les outils de
            // développement du navigateur mesurent déjà les images.
            return;
        }
        app.insert_resource(FpsCounter::new(Instant::now()))
            .add_systems(Last, log_fps);
    }
}

fn log_fps(mut counter: ResMut<FpsCounter>) {
    if let Some(sample) = counter.tick(Instant::now()) {
        info!(
            "images/s : {:.1} ({} images, frame la plus longue {:.1} ms)",
            sample.fps,
            sample.frames,
            sample.longest.as_secs_f64() * 1000.0
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_once_per_window() {
        let start = Instant::now();
        let mut counter = FpsCounter::new(start);
        let frame = Duration::from_millis(10);
        let mut samples = Vec::new();
        for i in 1..=250u32 {
            if let Some(sample) = counter.tick(start + frame * i) {
                samples.push(sample);
            }
        }
        assert_eq!(samples.len(), 2);
        assert_eq!(samples[0].frames, 100);
        assert!((samples[0].fps - 100.0).abs() < 0.01);
        assert_eq!(samples[0].longest, frame);
    }

    #[test]
    fn longest_frame_is_tracked() {
        let start = Instant::now();
        let mut counter = FpsCounter::new(start);
        counter.tick(start + Duration::from_millis(10));
        counter.tick(start + Duration::from_millis(60));
        let sample = counter.tick(start + Duration::from_millis(1000)).unwrap();
        assert_eq!(sample.frames, 3);
        assert_eq!(sample.longest, Duration::from_millis(940));
    }
}
