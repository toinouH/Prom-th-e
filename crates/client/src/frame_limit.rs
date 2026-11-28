// SPDX-License-Identifier: MIT
//! Limiteur d'images par seconde.
//!
//! À la fin de chaque frame, on dort jusqu'à l'échéance de la suivante. Les
//! échéances avancent d'une période fixe, sans dérive ; une frame en retard
//! ne déclenche pas de rattrapage en rafale. Avec le rendu en pipeline de
//! Bevy, freiner le monde principal freine aussi le rendu.
//!
//! Dans le navigateur, c'est `requestAnimationFrame` qui cadence : le
//! limiteur n'y fait rien.

use std::time::Duration;

use bevy::prelude::*;

/// Durée d'une frame pour une limite donnée ; `None` si pas de limite.
pub fn period(max_fps: u32) -> Option<Duration> {
    (max_fps > 0).then(|| Duration::from_secs(1) / max_fps)
}

/// Combien dormir, et la nouvelle référence, pour une frame finie à `now`
/// alors que la précédente était calée sur `last`.
pub fn plan<T>(last: T, period: Duration, now: T) -> (Duration, T)
where
    T: Copy
        + PartialOrd
        + std::ops::Add<Duration, Output = T>
        + std::ops::Sub<T, Output = Duration>,
{
    let target = last + period;
    if now < target {
        (target - now, target)
    } else {
        // En retard : on repart de maintenant, sans rattraper.
        (Duration::ZERO, now)
    }
}

/// Limite le jeu à `max_fps` images par seconde (0 = pas de limite).
pub struct FrameLimitPlugin {
    pub max_fps: u32,
}

impl Plugin for FrameLimitPlugin {
    fn build(&self, app: &mut App) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(period) = period(self.max_fps) {
            app.insert_resource(native::FrameLimiter {
                period,
                last: std::time::Instant::now(),
            })
            .add_systems(Last, native::limit_frame_rate);
            info!("images par seconde limitées à {}", self.max_fps);
        }
        #[cfg(target_arch = "wasm32")]
        let _ = app;
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::time::{Duration, Instant};

    use bevy::prelude::*;

    #[derive(Resource)]
    pub struct FrameLimiter {
        pub period: Duration,
        pub last: Instant,
    }

    pub fn limit_frame_rate(mut limiter: ResMut<FrameLimiter>) {
        let (sleep, next) = super::plan(limiter.last, limiter.period, Instant::now());
        if !sleep.is_zero() {
            std::thread::sleep(sleep);
        }
        limiter.last = next;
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

    // Instants simulés : des durées depuis une origine arbitraire.
    #[test]
    fn early_frames_sleep_until_the_deadline_without_drift() {
        let period = Duration::from_millis(10);
        let (sleep, next) = plan(Duration::ZERO, period, Duration::from_millis(4));
        assert_eq!(sleep, Duration::from_millis(6));
        assert_eq!(next, Duration::from_millis(10));

        let (sleep, next) = plan(next, period, Duration::from_millis(13));
        assert_eq!(sleep, Duration::from_millis(7));
        assert_eq!(next, Duration::from_millis(20));
    }

    #[test]
    fn late_frames_do_not_catch_up() {
        let period = Duration::from_millis(10);
        let (sleep, next) = plan(Duration::ZERO, period, Duration::from_millis(35));
        assert_eq!(sleep, Duration::ZERO);
        assert_eq!(next, Duration::from_millis(35));
    }
}
