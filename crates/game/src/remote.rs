// SPDX-License-Identifier: MIT
//! Entités répliquées depuis le serveur et leur interpolation : chacune est
//! affichée un peu dans le passé ([`INTERPOLATION_DELAY`] pas), entre deux
//! états reçus, à n'importe quel rythme d'affichage.

use std::collections::VecDeque;

use client_net::game::{Appearance, EntityId, EntityState};
use glam::Vec3;

/// Retard de l'interpolation, en pas : de quoi absorber un paquet perdu.
pub const INTERPOLATION_DELAY: f64 = 2.0;
/// États gardés par entité.
pub const HISTORY: usize = 64;
/// Au-delà du dernier état reçu, on prolonge au plus d'un pas, puis on attend.
pub const MAX_EXTRAPOLATION: f64 = 1.0;

/// Entité répliquée depuis le serveur.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteEntity {
    pub id: EntityId,
    pub appearance: Appearance,
    /// États reçus, par tick croissant.
    pub history: VecDeque<(u32, EntityState)>,
    /// Points de vie et leur maximum, si l'entité peut être touchée.
    pub health: Option<(u16, u16)>,
    /// Instant local (s) où elle est tombée, tant qu'elle est à terre.
    pub fell: Option<f64>,
}

impl RemoteEntity {
    pub fn record(&mut self, tick: u32, state: EntityState) {
        // Paquets dans le désordre : on insère à sa place, sans doublon.
        let at = self.history.partition_point(|(t, _)| *t < tick);
        if self.history.get(at).is_some_and(|(t, _)| *t == tick) {
            return;
        }
        self.history.insert(at, (tick, state));
        while self.history.len() > HISTORY {
            self.history.pop_front();
        }
    }
}

/// État interpolé au tick `at` ; maintient le dernier état au-delà de
/// [`MAX_EXTRAPOLATION`] pas.
pub fn interpolate(history: &VecDeque<(u32, EntityState)>, at: f64) -> Option<EntityState> {
    let (first_tick, first) = *history.front()?;
    if at <= f64::from(first_tick) {
        return Some(first);
    }
    let after = history.partition_point(|(t, _)| f64::from(*t) <= at);
    if after == history.len() {
        // Plus récent que tout : on prolonge le dernier mouvement, un peu.
        let (last_tick, last) = history[history.len() - 1];
        let Some(&(previous_tick, previous)) = history.get(history.len().wrapping_sub(2)) else {
            return Some(last);
        };
        let ahead = (at - f64::from(last_tick)).min(MAX_EXTRAPOLATION);
        let span = f64::from(last_tick - previous_tick);
        return Some(blend(previous, last, (1.0 + ahead / span) as f32));
    }
    let (before_tick, before) = history[after - 1];
    let (next_tick, next) = history[after];
    let t = (at - f64::from(before_tick)) / f64::from(next_tick - before_tick);
    Some(blend(before, next, t as f32))
}

fn blend(from: EntityState, to: EntityState, t: f32) -> EntityState {
    let a = Vec3::from(from.position);
    let b = Vec3::from(to.position);
    // Lacet par le plus court chemin.
    let mut turn = (to.yaw - from.yaw) % std::f32::consts::TAU;
    if turn > std::f32::consts::PI {
        turn -= std::f32::consts::TAU;
    } else if turn < -std::f32::consts::PI {
        turn += std::f32::consts::TAU;
    }
    EntityState {
        position: a.lerp(b, t).into(),
        yaw: from.yaw + turn * t,
        crouch: (from.crouch + (to.crouch - from.crouch) * t).clamp(0.0, 1.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32, yaw: f32) -> EntityState {
        EntityState {
            position: [x, 0.0, 0.0],
            yaw,
            crouch: 0.0,
        }
    }

    #[test]
    fn interpolates_between_ticks_and_extrapolates_one_tick_at_most() {
        let history: VecDeque<_> = [(10, at(0.0, 0.0)), (12, at(2.0, 0.0))].into();
        assert_eq!(interpolate(&history, 5.0), Some(at(0.0, 0.0)));
        assert_eq!(interpolate(&history, 11.0), Some(at(1.0, 0.0)));
        assert_eq!(interpolate(&history, 12.5).unwrap().position[0], 2.5);
        // Au-delà d'un pas, on n'invente plus rien.
        assert_eq!(interpolate(&history, 20.0).unwrap().position[0], 3.0);
        assert_eq!(interpolate(&VecDeque::new(), 1.0), None);
    }

    #[test]
    fn yaw_takes_the_short_way_round() {
        let history: VecDeque<_> = [(0, at(0.0, 3.0)), (2, at(0.0, -3.0))].into();
        let middle = interpolate(&history, 1.0).unwrap().yaw;
        // 3 → −3 rad : par π, pas par 0.
        assert!((middle.rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI).abs() < 0.01);
    }

    #[test]
    fn history_is_ordered_deduplicated_and_bounded() {
        let mut entity = RemoteEntity {
            id: 1,
            appearance: Appearance {
                hero: "mannequin".into(),
                skin: None,
            },
            history: VecDeque::new(),
            health: None,
            fell: None,
        };
        for tick in [3, 1, 2, 2, 5] {
            entity.record(tick, at(tick as f32, 0.0));
        }
        let ticks: Vec<u32> = entity.history.iter().map(|(t, _)| *t).collect();
        assert_eq!(ticks, [1, 2, 3, 5]);
        for tick in 10..200 {
            entity.record(tick, at(0.0, 0.0));
        }
        assert_eq!(entity.history.len(), HISTORY);
    }
}
