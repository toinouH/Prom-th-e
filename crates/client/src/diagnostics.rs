// SPDX-License-Identifier: MIT
//! Compteur d'images par seconde dans le journal (`[debug] log_fps`).
//!
//! Chaque seconde, une ligne donne le nombre d'images réellement produites
//! la frame la plus longue, la médiane, celle que 1 % des frames dépassent, et
//! l'écart moyen d'une frame à la suivante (la régularité). Sert à vérifier le limiteur, par exemple pendant
//! un déplacement de fenêtre.

use std::time::{Duration, Instant};

use bevy::prelude::*;

/// Fenêtre de mesure.
const WINDOW: Duration = Duration::from_secs(1);

/// Statistiques d'une fenêtre de mesure.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub median: Duration,
    /// 1 % des frames durent plus.
    pub slow: Duration,
    /// Écart moyen entre une frame et la précédente.
    pub jitter: Duration,
    pub frames: u32,
    pub fps: f64,
    pub longest: Duration,
}

/// Accumule les frames et produit un échantillon à chaque fenêtre écoulée.
#[derive(Resource)]
pub struct FpsCounter {
    started: Instant,
    last: Instant,
    frames: Vec<Duration>,
}

impl FpsCounter {
    pub fn new(now: Instant) -> Self {
        Self {
            started: now,
            last: now,
            frames: Vec::new(),
        }
    }

    /// Compte une frame finie à `now` ; renvoie un échantillon si la
    /// fenêtre de mesure est écoulée.
    pub fn tick(&mut self, now: Instant) -> Option<Sample> {
        self.frames.push(now - self.last);
        self.last = now;
        let elapsed = now - self.started;
        if elapsed < WINDOW {
            return None;
        }
        let count = self.frames.len();
        let jumps = self.frames.windows(2).map(|pair| pair[0].abs_diff(pair[1]));
        let jitter = jumps.sum::<Duration>() / (count as u32).saturating_sub(1).max(1);
        self.frames.sort_unstable();
        let sample = Sample {
            median: self.frames[count / 2],
            slow: self.frames[count - 1 - count / 100],
            jitter,
            frames: count as u32,
            fps: count as f64 / elapsed.as_secs_f64(),
            longest: self.frames[count - 1],
        };
        self.started = now;
        self.frames.clear();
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
        let ms = |time: Duration| time.as_secs_f64() * 1000.0;
        info!(
            "images/s : {:.1} ({} images, médiane {:.1} ms, 1 % au-dessus de {:.1}, la plus longue {:.1}, écart moyen {:.2})",
            sample.fps,
            sample.frames,
            ms(sample.median),
            ms(sample.slow),
            ms(sample.longest),
            ms(sample.jitter),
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
        assert_eq!(
            (samples[0].median, samples[0].jitter),
            (frame, Duration::ZERO)
        );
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
