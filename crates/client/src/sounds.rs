// SPDX-License-Identifier: MIT
//! Ce que le jeu fait entendre.
//!
//! Les tirs et les capacités laissent leurs sons dans [`Combat::sounds`] ; ici
//! s'ajoutent ceux qui se lisent dans l'état des joueurs : pas, réceptions et
//! rechargement. Tout part vers `client_audio`, avec la place des oreilles.

use std::collections::HashMap;
use std::sync::Arc;

use bevy::prelude::*;
use client_audio::{Ears, Play, Sound, Voice};
use client_render::ModelCamera;

use crate::anim::SPRINT;
use crate::combat::Combat;
use crate::sim::Game;

/// Temps d'un pied à l'autre, en secondes, quand le héros ne le dit pas.
const STEP: f32 = 0.3;
/// Au-delà de sa course, en part de celle-ci, un héros sprinte.
const FASTER: f32 = 1.2;
/// Vitesse d'un saut à son départ, en m/s : descendre une marche n'en est pas un.
const LEAP: f32 = 2.0;
/// Vitesse de chute à partir de laquelle on s'entend retomber, en m/s.
const HARD_LANDING: f32 = 3.5;
/// Au-delà, en une image, ce n'est plus de la marche : bond ou téléportation.
const JUMP: f32 = 1.0;

pub struct SoundsPlugin;

impl Plugin for SoundsPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(client_audio::AudioPlugin)
            .add_systems(PostUpdate, (listen, voice));
    }
}

/// Un marcheur : où il était, et le chemin fait depuis son dernier pas.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Walker {
    place: Vec3,
    path: f32,
}

impl Walker {
    /// Avance jusqu'à `place` ; vrai si un pas s'entend.
    fn advance(&mut self, place: Vec3, grounded: bool, stride: f32) -> bool {
        let moved = (place - self.place).with_y(0.0).length();
        self.place = place;
        if !grounded || moved > JUMP {
            return false;
        }
        self.path += moved;
        if self.path < stride {
            return false;
        }
        self.path %= stride;
        true
    }
}

/// Les oreilles suivent la caméra.
fn listen(camera: Res<ModelCamera>, game: Res<Game>, mut ears: ResMut<Ears>) {
    ears.position = camera.eye;
    ears.forward = camera.target - camera.eye;
    let world = game.local.world.as_ref();
    if world.map(std::sync::Arc::as_ptr) != ears.world.as_ref().map(std::sync::Arc::as_ptr) {
        ears.world = world.cloned();
    }
}

fn voice(
    time: Res<Time<Real>>,
    game: Res<Game>,
    mut combat: ResMut<Combat>,
    mut out: MessageWriter<Play>,
    mut voice: ResMut<Voice>,
    mut own: Local<(Walker, bool, f32, bool)>,
    mut others: Local<HashMap<u32, Walker>>,
) {
    let same = |a: &Option<Arc<_>>, b: &Option<Arc<_>>| {
        a.as_ref().map(Arc::as_ptr) == b.as_ref().map(Arc::as_ptr)
    };
    if !same(&combat.voice, &voice.0) {
        voice.0.clone_from(&combat.voice);
    }
    out.write_batch(combat.sounds.drain(..));
    let mut own_sound = |sound| {
        out.write(Play {
            sound,
            at: None,
            own: true,
        });
    };
    let state = &game.local.predicted;
    let (walker, was_grounded, fall, was_reloading) = &mut *own;
    let mover = &game.local.kit.mover;
    let hero = voice.0.as_ref();
    let foot = |crouch: f32, speed: f32| {
        let (sound, pace) = if crouch >= 0.5 {
            (Sound::Sneak, mover.crouch_forward)
        } else if speed > mover.run_forward * FASTER {
            (Sound::Sprint, mover.run_forward * SPRINT)
        } else {
            (Sound::Step, mover.run_forward)
        };
        // Comme l'animation, les pas suivent le chemin fait.
        let every = hero.and_then(|hero| hero.every(sound)).unwrap_or(STEP);
        (sound, pace * every)
    };
    let speed = Vec3::from(state.velocity).with_y(0.0).length();
    let (step, stride) = foot(state.crouch, speed);
    if walker.advance(state.position.into(), state.grounded, stride) {
        own_sound(step);
    }
    if !state.grounded && *was_grounded && state.velocity[1] > LEAP {
        own_sound(Sound::Jump);
    }
    if state.grounded && !*was_grounded && *fall < -HARD_LANDING {
        own_sound(Sound::Land);
    }
    *was_grounded = state.grounded;
    *fall = state.velocity[1];
    let reloading = game.local.weapon.is_some_and(|weapon| weapon.reload > 0.0);
    if reloading && !*was_reloading {
        own_sound(Sound::Reload);
    }
    *was_reloading = reloading;

    let shown: Vec<_> = game.remotes_at(time.elapsed_secs_f64()).collect();
    others.retain(|id, _| shown.iter().any(|(remote, _)| remote.id == *id));
    for (remote, state) in shown {
        let place = Vec3::from(state.position);
        let walker = others
            .entry(remote.id)
            .or_insert(Walker { place, path: 0.0 });
        // Le réseau ne dit pas s'ils touchent le sol : montée et descente nettes
        // sont un saut.
        let level = (place.y - walker.place.y).abs() < 0.05;
        let (sound, stride) = foot(state.crouch, 0.0);
        if walker.advance(place, level, stride) {
            out.write(Play {
                sound,
                at: Some(place),
                own: false,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_follow_the_distance_and_not_the_time() {
        let mut walker = Walker::default();
        let mut steps = 0;
        for index in 1..=600 {
            let place = Vec3::X * index as f32 * 0.025;
            steps += u32::from(walker.advance(place, true, 2.1));
        }
        assert_eq!(steps, 7, "15 m");
        // Ni en l'air, ni pendant un bond de capacité.
        assert!(!walker.advance(Vec3::X * 15.9, false, 2.1));
        assert!(!walker.advance(Vec3::X * 25.0, true, 2.1));
    }
}
