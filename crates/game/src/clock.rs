// SPDX-License-Identifier: MIT
//! Horloge du serveur vue du client.

use std::time::Duration;

use client_net::game::LEGACY_TICK;

/// Correspondance entre l'horloge locale et les ticks du serveur.
///
/// On retient le plus petit décalage observé (temps local − tick × pas) :
/// c'est celui des paquets arrivés le plus vite, donc le moins bruité. Il se
/// relâche lentement pour suivre une latence qui augmente.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerClock {
    pub tick: Duration,
    offset: Option<f64>,
    last_sample: f64,
}

impl Default for ServerClock {
    fn default() -> Self {
        Self {
            tick: LEGACY_TICK,
            offset: None,
            last_sample: 0.0,
        }
    }
}

/// Relâchement du décalage, en secondes par seconde.
const OFFSET_RELAX: f64 = 0.002;

impl ServerClock {
    /// Un état du tick `tick` arrive à l'instant local `now` (secondes).
    pub fn observe(&mut self, tick: u32, now: f64) {
        let sample = now - f64::from(tick) * self.tick.as_secs_f64();
        let relaxed = self
            .offset
            .map(|offset| offset + (now - self.last_sample).max(0.0) * OFFSET_RELAX);
        self.offset = Some(relaxed.map_or(sample, |relaxed| relaxed.min(sample)));
        self.last_sample = now;
    }

    /// Tick (fractionnaire) du serveur à l'instant local `now`.
    pub fn server_tick(&self, now: f64) -> Option<f64> {
        Some((now - self.offset?) / self.tick.as_secs_f64())
    }

    /// Change de pas ; l'ancien décalage ne vaut plus.
    pub fn set_tick(&mut self, tick: Duration) {
        if tick != self.tick {
            self.tick = tick;
            self.offset = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_follows_the_fastest_packets_and_relaxes() {
        let mut clock = ServerClock::default();
        assert_eq!(clock.server_tick(1.0), None);
        // Tick 100 à 2,0 s, puis un paquet en retard de 30 ms.
        clock.observe(100, 2.0);
        clock.observe(101, 2.016 + 0.030);
        let tick = clock.server_tick(2.032).unwrap();
        // Le paquet en retard est ignoré ; seul le relâchement (2 ms/s) décale un peu.
        assert!((tick - 102.0).abs() < 0.01, "{tick}");
        // Changer de pas remet l'horloge à zéro.
        clock.set_tick(Duration::from_millis(8));
        assert_eq!(clock.server_tick(3.0), None);
    }
}
