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
use std::sync::Arc;
use std::time::Duration;

use bevy::prelude::*;
use bevy_seedling::context::SampleRate;
use bevy_seedling::firewheel::dsp::distance_attenuation::DistanceAttenuation;
use bevy_seedling::platform::cpal::CpalConfig;
use bevy_seedling::prelude::*;

use client_assets::sounds::{Moment, Take};

use crate::recorded::{self, Decoding};
use crate::space::{self, Kind, Probe, Space};
use crate::{Audio, Ears, HeroSounds, Play, Profile, Sound, Voice, synth};

/// Sortie : 480 échantillons à 48 kHz, soit 10 ms de retard. Un tir doit
/// s'entendre quand il se voit.
pub fn stream() -> AudioStreamConfig<CpalConfig> {
    let mut config = CpalConfig::default();
    config.output.desired_sample_rate = Some(48_000);
    config.output.desired_block_frames = Some(480);
    AudioStreamConfig(config)
}

pub struct EnginePlugin;

impl Plugin for EnginePlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(AudioGraphTemplate::Minimal)
            .init_resource::<Around>()
            .init_resource::<Recorded>()
            .init_resource::<Queue>()
            .add_systems(Startup, build)
            .add_systems(
                Update,
                (
                    make_sounds.run_if(
                        resource_exists::<SampleRate>.and_then(not(resource_exists::<Samples>)),
                    ),
                    recordings.run_if(resource_exists::<SampleRate>),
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

/// Enregistrements du héros, une fois décodés.
#[derive(Resource, Default)]
struct Recorded {
    decoding: Option<(Arc<HeroSounds>, Decoding)>,
    sounds: Arc<HeroSounds>,
    samples: HashMap<String, Sample>,
    /// Force ordinaire de chaque son, tout près, pour soi (vrai) ou un autre.
    usual: HashMap<(String, bool), f32>,
}

#[derive(Clone)]
struct Sample {
    handle: Handle<AudioSample>,
    peak: f32,
    loud: f32,
}

impl Recorded {
    /// Mesure la force ordinaire de chaque son, sur quelques tirages.
    fn weigh(&mut self) {
        const DRAWS: u32 = 16;
        let mut random = dice(1);
        for (role, heard) in &self.sounds.file.sounds {
            for own in [true, false] {
                let draws = (0..DRAWS).map(|_| {
                    let takes = heard.takes(own, Moment::default(), &mut random);
                    let loud = |take: &Take| {
                        let sample = self.samples.get(take.file);
                        (take.gain * sample.map_or(0.0, |sample| sample.loud)).powi(2)
                    };
                    takes.iter().map(loud).sum::<f32>()
                });
                let usual = (draws.sum::<f32>() / DRAWS as f32).sqrt();
                self.usual.insert((role.clone(), own), usual);
            }
        }
    }
}

/// Nombres au hasard de 0 à 1 exclu (xorshift : assez pour l'oreille).
fn dice(mut state: u32) -> impl FnMut() -> f32 {
    move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        (state >> 8) as f32 / (1 << 24) as f32
    }
}

/// Prises qui attendent leur tour, et de quoi tirer au hasard.
#[derive(Resource)]
struct Queue {
    waiting: Vec<(f32, Voiced)>,
    random: Box<dyn FnMut() -> f32 + Send + Sync>,
    /// Quand est parti le dernier tir du joueur, puis des autres.
    shots: [f32; 2],
    /// Sons que le jeu enchaîne : quand, et combien de fois de suite.
    chains: HashMap<(Sound, bool), (f32, usize)>,
}

impl Default for Queue {
    fn default() -> Self {
        Self {
            waiting: Vec::new(),
            random: Box::new(dice(1)),
            shots: [f32::NEG_INFINITY; 2],
            chains: HashMap::new(),
        }
    }
}

/// Un son prêt à partir.
#[derive(Clone)]
struct Voiced {
    sample: Handle<AudioSample>,
    level: f32,
    speed: f32,
    priority: i32,
    signal: bool,
    /// Où, et ce que les murs en laissent.
    at: Option<(Vec3, f32)>,
    /// Le volume tient déjà compte de la distance.
    recorded: bool,
}

/// Le lieu où l'on écoute.
#[derive(Resource)]
struct Around {
    probe: Probe,
    /// Adouci : on entre dans une pièce sans à-coup.
    shown: Space,
    kind: Kind,
    timer: Timer,
    /// Dernière place mesurée, et mesures faites depuis.
    place: Vec3,
    settled: usize,
}

impl Default for Around {
    fn default() -> Self {
        Self {
            probe: Probe::default(),
            shown: Space::default(),
            kind: Kind::Open,
            timer: Timer::new(Duration::from_millis(30), TimerMode::Repeating),
            place: Vec3::ZERO,
            settled: 0,
        }
    }
}

/// Sons du casque 3D joués ensemble ; les suivants passent par le placement
/// simple.
const IN_3D: usize = 8;
/// Volume sous lequel un son ne s'entend plus : −54 dB.
const FAINTEST: f32 = 0.002;
/// Importance à partir de laquelle un son a droit au casque 3D même loin.
const THREAT: i32 = 5;
/// En deçà, tout y a droit, en mètres.
const CLOSE: f32 = 12.0;
/// Deux tirs plus rapprochés, en secondes, sont de la même rafale.
const BURST: f32 = 0.15;
/// Force d'un son de poids 1. Le jeu mixe certains sons très au-dessus de la
/// pleine échelle et compte sur son propre compresseur : on garde ses rapports
/// entre couches et selon la distance, mais pas ses volumes d'un son à l'autre.
const FULL: f32 = 0.3;
/// Une couche plus faible ne s'entend pas sous les autres.
const BURIED: f32 = 0.01;
/// Part envoyée à la réverbération : les enregistrements ont déjà un peu de la
/// leur.
const SENT: f32 = 0.5;

/// Volume qui multiplie les échantillons par `factor` : celui du moteur est
/// une puissance, son carré.
fn amplitude(factor: f32) -> Volume {
    Volume::Linear(factor.max(0.0).sqrt())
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
    let send = || SendNode::new(Volume::Linear(SENT), Room);
    commands.spawn((
        SamplerPool(Placed),
        PoolSize(8..=32),
        sample_effects![SpatialBasicNode::default(), send()],
    ));
    // Un filtre par oreille et par son, dix fois plus cher : réservé à ce qui
    // compte ([`IN_3D`]).
    commands.spawn((
        SamplerPool(PlacedInHeadphones),
        PoolSize(IN_3D..=IN_3D),
        sample_effects![HrtfNode::default(), send()],
    ));
    commands.spawn((SamplerPool(Own), PoolSize(8..=32), sample_effects![send()]));
    commands.spawn((SamplerPool(Signals), PoolSize(2..=8)));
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
    // Immobile, et tout mesuré : rien de neuf à apprendre.
    if around.settled > space::TURNS && ears.position.distance(around.place) < 0.1 {
        return;
    }
    if ears.position.distance(around.place) >= 0.1 {
        around.place = ears.position;
        around.settled = 0;
    }
    around.settled += 1;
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
    // Le moteur élève au carré : la moitié du curseur sonne à moitié fort.
    main.volume = Volume::Linear(audio.volume.clamp(0.0, 1.0));
}

/// Décode les enregistrements du héros, et les prend quand ils sont prêts.
fn recordings(
    voice: Res<Voice>,
    rate: Res<SampleRate>,
    mut recorded: ResMut<Recorded>,
    mut assets: ResMut<Assets<AudioSample>>,
) {
    if voice.is_changed() {
        // Un autre héros : ses sons remplacent les précédents.
        *recorded = Recorded::default();
        recorded.decoding = voice.0.clone().map(|sounds| {
            let decoding = recorded::start(sounds.clone(), rate.get());
            (sounds, decoding)
        });
    }
    let ready = recorded.decoding.as_ref().and_then(|(sounds, decoding)| {
        let decoded = decoding.lock().ok()?.try_recv().ok()?;
        Some((sounds.clone(), decoded))
    });
    let Some((sounds, decoded)) = ready else {
        return;
    };
    let wanted = sounds.recordings.len();
    let samples = decoded.into_iter().map(|(name, recording)| {
        let (peak, loud) = (recording.peak, recording.loud);
        let handle = assets.add(AudioSample::new(recording, rate.get()));
        (name, Sample { handle, peak, loud })
    });
    *recorded = Recorded {
        decoding: None,
        samples: samples.collect(),
        usual: HashMap::new(),
        sounds,
    };
    recorded.weigh();
    let count = recorded.samples.len();
    info!("son : {count} enregistrements du héros sur {wanted}");
}

/// Ce qu'un ordre fait entendre, et dans combien de temps.
fn voices(
    order: &Play,
    recorded: &Recorded,
    provisional: &Samples,
    moment: Moment,
    random: &mut impl FnMut() -> f32,
) -> Vec<(f32, Voiced)> {
    let (level, priority) = order.sound.weight();
    let base = |sample: &Handle<AudioSample>| Voiced {
        sample: sample.clone(),
        level,
        speed: 1.0,
        priority,
        signal: order.sound.is_signal(),
        at: None,
        recorded: false,
    };
    let own = order.own;
    let role = order.sound.role();
    let heard = role.and_then(|role| recorded.sounds.file.sounds.get(role));
    let takes = heard.map(|heard| heard.takes(own, moment, random));
    let usual = role.and_then(|role| recorded.usual.get(&(role.to_owned(), own)));
    let scale = level * FULL / usual.copied().unwrap_or(1.0).max(1e-6);
    let mut found: Vec<_> = takes
        .iter()
        .flatten()
        .filter_map(|take: &Take| {
            let sample = recorded.samples.get(take.file)?;
            let voiced = Voiced {
                level: (take.gain * sample.peak * scale).min(1.0),
                speed: take.speed.clamp(0.25, 4.0),
                recorded: true,
                ..base(&sample.handle)
            };
            (voiced.level > BURIED).then_some((take.delay, voiced))
        })
        .collect();
    // Le jeu se tait parfois exprès : loin, ou au milieu d'une rafale. Le son
    // calculé ne sert que si le héros n'a pas le sien.
    let known = heard.is_some() && !recorded.samples.is_empty();
    let headshot = order.sound == Sound::Headshot;
    if (!known || headshot)
        && let Some(sample) = provisional.0.get(&order.sound)
    {
        found.push((0.0, base(sample)));
    }
    found
}

fn play(
    mut commands: Commands,
    mut orders: MessageReader<Play>,
    (samples, recorded): (Res<Samples>, Res<Recorded>),
    mut queue: ResMut<Queue>,
    time: Res<Time<Real>>,
    (audio, ears, around): (Res<Audio>, Res<Ears>, Res<Around>),
    in_3d: Query<(), With<PlacedInHeadphones>>,
) {
    let queue = &mut *queue;
    if audio.volume <= 0.0 {
        orders.clear();
        queue.waiting.clear();
        return;
    }
    let now = time.elapsed_secs();
    for (left, _) in &mut queue.waiting {
        *left -= time.delta_secs();
    }
    for order in orders.read() {
        let mut moment = Moment {
            distance: order.at.map_or(0.0, |at| ears.position.distance(at)),
            place: around.shown.place(),
            again: false,
            rank: 0,
        };
        if order.sound == Sound::Shot {
            let last = &mut queue.shots[usize::from(!order.own)];
            moment.again = now - *last < BURST;
            *last = now;
        }
        let role = order.sound.role();
        let heard = role.and_then(|role| recorded.sounds.file.sounds.get(role));
        if let Some(pause) = heard.and_then(|heard| heard.pause) {
            let chain = queue.chains.entry((order.sound, order.own));
            let (last, rank) = chain.or_insert((f32::NEG_INFINITY, 0));
            *rank = if now - *last < pause { *rank + 1 } else { 0 };
            *last = now;
            moment.rank = *rank;
        }
        let at = order
            .at
            .map(|at| (at, space::heard(ears.position, at, ears.world.as_deref())));
        let family = audio.family(order.sound.family()).clamp(0.0, 1.0);
        if family <= 0.0 {
            continue;
        }
        let voices = voices(order, &recorded, &samples, moment, &mut queue.random);
        let voices = voices.into_iter();
        queue.waiting.extend(voices.map(|(delay, voice)| {
            // Un curseur à moitié sonne à moitié fort, comme le volume.
            let level = voice.level
                * if voice.recorded {
                    family * family
                } else {
                    family
                };
            (delay, Voiced { at, level, ..voice })
        }));
    }
    let mut left = IN_3D.saturating_sub(in_3d.iter().count());
    for (_, voice) in queue.waiting.extract_if(.., |(left, _)| *left <= 0.0) {
        start(&mut commands, voice, &audio, &ears, &mut left);
    }
}

/// Fait partir un son dans le graphe ; `in_3d` : places libres au casque 3D.
fn start(commands: &mut Commands, voice: Voiced, audio: &Audio, ears: &Ears, in_3d: &mut usize) {
    let player = |level| {
        (
            SamplePlayer::new(voice.sample.clone()).with_volume(if voice.recorded {
                amplitude(level)
            } else {
                Volume::Linear(level)
            }),
            PlaybackSettings::default().with_speed(f64::from(voice.speed)),
            SamplePriority(voice.priority),
        )
    };
    let Some((at, heard)) = voice.at else {
        if voice.signal {
            commands.spawn((Signals, player(voice.level)));
        } else {
            commands.spawn((Own, player(voice.level)));
        }
        return;
    };
    let distance = ears.position.distance(at);
    let level = voice.level * (0.35 + 0.65 * heard);
    // Moitié moins fort à dix mètres, puis chaque fois qu'elle double ; un
    // enregistrement suit la courbe du jeu, déjà comptée.
    let distance_attenuation = DistanceAttenuation {
        distance_gain_factor: if voice.recorded { 0.0 } else { 1.0 },
        ..default()
    };
    let faded = if voice.recorded {
        level
    } else {
        level * 5.0 / distance.max(5.0)
    };
    if faded < FAINTEST {
        return;
    }
    let muffle_cutoff_hz = space::cutoff(heard);
    let place = Transform::from_translation(at);
    let matters = voice.priority >= THREAT || distance < CLOSE;
    if audio.profile == Profile::Headphones && matters && *in_3d > 0 {
        *in_3d -= 1;
        let effect = HrtfNode {
            muffle_cutoff_hz,
            distance_attenuation,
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
            distance_attenuation,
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
