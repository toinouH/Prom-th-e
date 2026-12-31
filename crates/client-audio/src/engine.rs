// SPDX-License-Identifier: MIT
//! Le graphe sonore.
//!
//! ```text
//! sons du monde ─ place ─┬──────────────────────────► sortie
//! sons du joueur ────────┤                             ▲
//! signaux ───────────────│─────────────────────────────┤
//!                        └► réverbération ─ dosage ────┘
//! ```
//! Une seule réverbération pour tous : chacun y envoie une part de son signal,
//! et le lieu règle sa taille et son dosage.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::time::Duration;

use bevy::prelude::*;
use bevy_seedling::context::SampleRate;
use bevy_seedling::prelude::*;

use crate::space::{self, Kind, Probe, Space};
use crate::{Audio, Ears, Play, Profile, Sound, synth};

pub struct EnginePlugin;

impl Plugin for EnginePlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(AudioGraphTemplate::Minimal)
            .init_resource::<Around>()
            .add_systems(Startup, build)
            .add_systems(
                Update,
                (
                    make_sounds.run_if(
                        resource_exists::<SampleRate>.and_then(not(resource_exists::<Samples>)),
                    ),
                    measure,
                    apply.run_if(resource_changed::<Audio>),
                    play.run_if(resource_exists::<Samples>),
                )
                    .chain(),
            );
    }
}

/// Sons du monde, au casque ou non : les deux existent, le profil choisit.
#[derive(PoolLabel, Debug, Clone, PartialEq, Eq, Hash)]
struct Placed;
#[derive(PoolLabel, Debug, Clone, PartialEq, Eq, Hash)]
struct PlacedInHeadphones;
/// Sons du joueur lui-même.
#[derive(PoolLabel, Debug, Clone, PartialEq, Eq, Hash)]
struct Own;
#[derive(PoolLabel, Debug, Clone, PartialEq, Eq, Hash)]
struct Signals;

#[derive(NodeLabel, Debug, Clone, PartialEq, Eq, Hash)]
struct Room;
#[derive(NodeLabel, Debug, Clone, PartialEq, Eq, Hash)]
struct Echo;

#[derive(Resource)]
struct Samples(HashMap<Sound, Handle<AudioSample>>);

/// Le lieu où l'on écoute.
#[derive(Resource)]
struct Around {
    probe: Probe,
    /// Adouci : on entre dans une pièce sans à-coup.
    shown: Space,
    kind: Kind,
    timer: Timer,
}

impl Default for Around {
    fn default() -> Self {
        Self {
            probe: Probe::default(),
            shown: Space::default(),
            kind: Kind::Open,
            timer: Timer::new(Duration::from_millis(30), TimerMode::Repeating),
        }
    }
}

fn build(mut commands: Commands) {
    commands.spawn(SpatialListener3D);
    commands
        .spawn((
            Room,
            FreeverbNode {
                damping: 0.6,
                width: 1.0,
                ..default()
            },
        ))
        .chain_node((Echo, VolumeNode::from_linear(0.0)));
    let send = || SendNode::new(Volume::UNITY_GAIN, Room);
    commands.spawn((
        SamplerPool(Placed),
        PoolSize(8..=24),
        sample_effects![SpatialBasicNode::default(), send()],
    ));
    // Plus cher : moins de sons à la fois.
    commands.spawn((
        SamplerPool(PlacedInHeadphones),
        PoolSize(4..=16),
        sample_effects![HrtfNode::default(), send()],
    ));
    commands.spawn((SamplerPool(Own), PoolSize(4..=12), sample_effects![send()]));
    commands.spawn((SamplerPool(Signals), PoolSize(2..=4)));
}

fn make_sounds(
    mut commands: Commands,
    rate: Res<SampleRate>,
    mut assets: ResMut<Assets<AudioSample>>,
) {
    let rate: NonZeroU32 = rate.get();
    let samples = Sound::ALL.map(|sound| {
        let voices = vec![synth::render(sound, rate.get())];
        (sound, assets.add(AudioSample::new(voices, rate)))
    });
    info!("son : {} Hz, {} sons provisoires", rate, samples.len());
    commands.insert_resource(Samples(samples.into()));
}

/// Suit les oreilles et le lieu où elles sont.
fn measure(
    time: Res<Time>,
    ears: Res<Ears>,
    mut around: ResMut<Around>,
    mut listener: Single<&mut Transform, With<SpatialListener3D>>,
    mut room: Single<&mut FreeverbNode>,
    mut echo: Single<&mut VolumeNode, With<Echo>>,
) {
    let forward = ears.forward.normalize_or(Vec3::NEG_Z);
    **listener = Transform::from_translation(ears.position).looking_to(forward, Vec3::Y);
    let around = &mut *around;
    if !around.timer.tick(time.delta()).just_finished() {
        return;
    }
    let space = around.probe.step(ears.position, ears.world.as_deref());
    let shown = &mut around.shown;
    shown.open += (space.open - shown.open) * 0.15;
    shown.size += (space.size - shown.size) * 0.15;
    if shown.kind() != around.kind {
        around.kind = shown.kind();
        debug!("espace : {:?}, {:.1} m", around.kind, shown.size);
    }
    let (size, level) = (shown.room(), shown.echo());
    // Rien n'est envoyé au moteur pour un changement qu'on n'entend pas.
    if (room.room_size - size).abs() > 0.01 {
        room.room_size = size;
    }
    if (echo.volume.linear() - level).abs() > 0.005 {
        echo.volume = Volume::Linear(level);
    }
}

fn apply(audio: Res<Audio>, mut main: Single<&mut VolumeNode, With<MainBus>>) {
    // L'oreille entend en puissances : la moitié du curseur sonne à moitié fort.
    main.volume = Volume::Linear(audio.volume.clamp(0.0, 1.0).powi(2));
}

fn play(
    mut commands: Commands,
    mut orders: MessageReader<Play>,
    samples: Res<Samples>,
    audio: Res<Audio>,
    ears: Res<Ears>,
) {
    if audio.volume <= 0.0 {
        orders.clear();
        return;
    }
    for order in orders.read() {
        let Some(sample) = samples.0.get(&order.sound) else {
            continue;
        };
        let (level, priority) = order.sound.weight();
        let player = |level| {
            (
                SamplePlayer::new(sample.clone()).with_volume(Volume::Linear(level)),
                SamplePriority(priority),
            )
        };
        let Some(at) = order.at else {
            if order.sound.is_signal() {
                commands.spawn((Signals, player(level)));
            } else {
                commands.spawn((Own, player(level)));
            }
            continue;
        };
        let heard = space::heard(ears.position, at, ears.world.as_deref());
        let level = level * (0.35 + 0.65 * heard);
        let muffle_cutoff_hz = space::cutoff(heard);
        let place = Transform::from_translation(at);
        if audio.profile == Profile::Headphones {
            let effect = HrtfNode {
                muffle_cutoff_hz,
                ..default()
            };
            commands.spawn((
                PlacedInHeadphones,
                player(level),
                place,
                sample_effects![effect],
            ));
        } else {
            let effect = SpatialBasicNode {
                muffle_cutoff_hz,
                panning_threshold: if audio.profile == Profile::Speakers {
                    1.0
                } else {
                    0.6
                },
                ..default()
            };
            commands.spawn((Placed, player(level), place, sample_effects![effect]));
        }
    }
}
