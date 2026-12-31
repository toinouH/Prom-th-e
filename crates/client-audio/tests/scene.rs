// SPDX-License-Identifier: MIT
//! Le moteur entier, sans carte son : la sortie va dans la mémoire.
#![cfg(not(target_arch = "wasm32"))]

use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use audioadapter_buffers::direct::InterleavedSlice;
use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use bevy_seedling::context::{AudioContext, SampleRate};
use bevy_seedling::firewheel::ActivateInfo;
use bevy_seedling::firewheel::backend::BackendProcessInfo;
use bevy_seedling::firewheel::node::StreamStatus;
use bevy_seedling::firewheel::processor::FirewheelProcessor;
use bevy_seedling::platform::initialize_stream;
use bevy_seedling::prelude::SeedlingStartupSystems;
use client_assets::sounds::{Heard, Node, Play as Plan, SoundFile};
use client_audio::{Audio, Ears, HeroSounds, Play, Profile, SilentAudioPlugin, Sound, Voice};
use promethee_sim::collision::CollisionMesh;

const RATE: NonZeroU32 = NonZeroU32::new(48_000).unwrap();
const BLOCK: usize = 256;
/// Trois blocs, 16 ms : une image à 62,5 Hz.
const STEP: Duration = Duration::from_millis(16);

#[derive(Resource)]
struct Processor(Mutex<FirewheelProcessor>);

/// Prend la place de la carte son.
fn start(mut context: ResMut<AudioContext>, mut commands: Commands) {
    let processor = context.with(|context| {
        context
            .activate(ActivateInfo {
                sample_rate: RATE,
                max_block_frames: NonZeroU32::new(BLOCK as u32).unwrap(),
                num_stream_in_channels: 2,
                num_stream_out_channels: 2,
                input_to_output_latency_seconds: 0.0,
            })
            .unwrap()
    });
    commands.insert_resource(Processor(Mutex::new(processor)));
    initialize_stream(SampleRate::new(RATE), commands);
}

struct Rig {
    app: App,
    processor: FirewheelProcessor,
    /// Gauche et droite entrelacées.
    heard: Vec<f32>,
    /// Temps passé dans le moteur.
    spent: Duration,
}

impl Rig {
    fn new(profile: Profile, world: Option<CollisionMesh>) -> Self {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), TransformPlugin))
            .insert_resource(TimeUpdateStrategy::ManualDuration(STEP))
            .add_plugins(SilentAudioPlugin)
            .insert_resource(Audio {
                volume: 1.0,
                profile,
                ..default()
            })
            .insert_resource(Ears {
                position: Vec3::Y * 1.5,
                forward: Vec3::NEG_Z,
                world: world.map(Arc::new),
            });
        app.add_systems(
            PostStartup,
            start.in_set(SeedlingStartupSystems::StreamInitialization),
        );
        app.finish();
        app.cleanup();
        app.update();
        let processor = app.world_mut().remove_resource::<Processor>();
        let processor = processor.unwrap().0.into_inner().unwrap();
        let mut rig = Self {
            app,
            processor,
            heard: Vec::new(),
            spent: Duration::ZERO,
        };
        // Le temps de bâtir le graphe et de mesurer le lieu.
        rig.run(120);
        rig.heard.clear();
        rig.spent = Duration::ZERO;
        rig
    }

    fn run(&mut self, steps: usize) {
        for _ in 0..steps {
            self.app.update();
            for _ in 0..3 {
                let silence = [0.0f32; BLOCK * 2];
                let mut out = [0.0f32; BLOCK * 2];
                let start = Instant::now();
                self.processor.process(
                    &InterleavedSlice::new(&silence, 2, BLOCK).unwrap(),
                    &mut InterleavedSlice::new_mut(&mut out, 2, BLOCK).unwrap(),
                    BackendProcessInfo {
                        frames: BLOCK,
                        process_timestamp: Some(start),
                        duration_since_stream_start: Duration::from_secs_f64(
                            self.heard.len() as f64 / 96_000.0,
                        ),
                        input_stream_status: StreamStatus::empty(),
                        output_stream_status: StreamStatus::empty(),
                        dropped_frames: 0,
                        process_to_playback_delay: None,
                    },
                );
                self.spent += start.elapsed();
                self.heard.extend(out);
            }
        }
    }

    /// Joue un son et écoute une seconde.
    fn listen(&mut self, sound: Sound, at: Option<Vec3>) -> &[f32] {
        self.app.world_mut().write_message(Play {
            sound,
            at,
            own: at.is_none(),
        });
        self.run(62);
        &self.heard
    }
}

fn power(samples: impl Iterator<Item = f32>) -> f32 {
    samples.map(|s| s * s).sum()
}

fn sides(heard: &[f32]) -> [f32; 2] {
    [0, 1].map(|side| power(heard.iter().skip(side).step_by(2).copied()))
}

/// Part de l'aigu : l'écart d'un échantillon au suivant.
fn brightness(heard: &[f32]) -> f32 {
    let left: Vec<f32> = heard.iter().step_by(2).copied().collect();
    power(left.windows(2).map(|w| w[1] - w[0])) / power(left.iter().copied()).max(1e-12)
}

fn block(low: Vec3, high: Vec3) -> CollisionMesh {
    let corner = |i: usize| {
        [
            if i & 1 == 0 { low.x } else { high.x },
            if i & 2 == 0 { low.y } else { high.y },
            if i & 4 == 0 { low.z } else { high.z },
        ]
    };
    let quads = [
        [0, 1, 5, 4],
        [2, 3, 7, 6],
        [0, 1, 3, 2],
        [4, 5, 7, 6],
        [0, 2, 6, 4],
        [1, 3, 7, 5],
    ];
    let triangles = quads
        .into_iter()
        .flat_map(|[a, b, c, d]| [[a, b, c], [a, c, d]])
        .collect();
    CollisionMesh::new((0..8).map(corner).collect(), triangles)
}

#[test]
fn a_sound_comes_from_its_side() {
    for profile in [Profile::Studio, Profile::Headphones, Profile::Speakers] {
        let mut rig = Rig::new(profile, None);
        // Regard vers −Z : +X est à droite.
        let [left, right] = sides(rig.listen(Sound::Shot, Some(Vec3::new(5.0, 1.5, 0.0))));
        assert!(
            right > left * 1.5 && right > 0.01,
            "{profile:?} : {left} {right}"
        );
        let mut rig = Rig::new(profile, None);
        let [left, right] = sides(rig.listen(Sound::Shot, None));
        assert!(
            (left / right - 1.0).abs() < 0.1,
            "{profile:?} : {left} {right}"
        );
    }
}

#[test]
fn a_far_sound_is_fainter() {
    let near = Rig::new(Profile::Studio, None)
        .listen(Sound::Shot, Some(Vec3::new(0.0, 1.5, -3.0)))
        .iter()
        .fold(0.0f32, |peak, s| peak.max(s.abs()));
    let far = Rig::new(Profile::Studio, None)
        .listen(Sound::Shot, Some(Vec3::new(0.0, 1.5, -40.0)))
        .iter()
        .fold(0.0f32, |peak, s| peak.max(s.abs()));
    assert!(near > far * 3.0 && far > 0.0, "{near} {far}");
}

#[test]
fn a_wall_keeps_the_low_notes() {
    let place = Some(Vec3::new(0.0, 1.5, -8.0));
    let wall = block(Vec3::new(-30.0, 0.0, -4.2), Vec3::new(30.0, 30.0, -4.0));
    let clear = brightness(Rig::new(Profile::Studio, None).listen(Sound::Shot, place));
    let behind = brightness(Rig::new(Profile::Studio, Some(wall)).listen(Sound::Shot, place));
    assert!(clear > behind * 3.0, "{clear} {behind}");
}

#[test]
fn a_room_rings_and_a_field_does_not() {
    let room = block(Vec3::new(-6.0, 0.0, -6.0), Vec3::new(6.0, 5.0, 6.0));
    // Après la fin du tir lui-même.
    let tail = |heard: &[f32]| power(heard[48_000 * 2 / 4..].iter().copied());
    let inside = tail(Rig::new(Profile::Studio, Some(room)).listen(Sound::Shot, None));
    let outside = tail(Rig::new(Profile::Studio, None).listen(Sound::Shot, None));
    assert!(
        inside > outside * 10.0 && inside > 1e-4,
        "{inside} {outside}"
    );
}

/// Coût du moteur, à lire : `cargo test --release -p client-audio -- --ignored
/// --nocapture`.
#[test]
#[ignore = "mesure"]
fn cost() {
    let cases = [
        ("silence", 0, Sound::Burst),
        ("8 explosions", 8, Sound::Burst),
        ("24 explosions", 24, Sound::Burst),
        ("tirs et pas", 2, Sound::Shot),
    ];
    for profile in [Profile::Studio, Profile::Headphones] {
        for (name, together, sound) in cases {
            let mut rig = Rig::new(profile, None);
            let started = Instant::now();
            for step in 0..600usize {
                // Une explosion dure 0,9 s, soit 56 pas.
                let period = if sound == Sound::Burst { 56 } else { 10 };
                for index in (0..together).filter(|i| (step + i * period / together) % period == 0)
                {
                    let turn = (step + index) as f32;
                    let at = Some(Vec3::new(turn.cos() * 6.0, 1.5, turn.sin() * 6.0));
                    rig.app.world_mut().write_message(Play {
                        sound,
                        at,
                        own: at.is_none(),
                    });
                }
                rig.run(1);
            }
            let whole = 600.0 * STEP.as_secs_f64() / 100.0;
            let engine = rig.spent.as_secs_f64() / whole;
            let game = (started.elapsed() - rig.spent).as_secs_f64() / whole;
            println!("{profile:?}, {name} : son {engine:.2} %, jeu {game:.2} % d'un cœur");
        }
    }
}

/// Une note tenue une demi-seconde, en WAV : reconnue à son contenu.
fn note(hertz: f32, level: f32) -> Arc<[u8]> {
    let samples = (0..24_000).map(|i| (i as f32 * hertz * std::f32::consts::TAU / 48_000.0).sin());
    let data: Vec<u8> = samples
        .flat_map(|s| ((s * level * 32_767.0) as i16).to_le_bytes())
        .collect();
    let mut file = b"RIFF".to_vec();
    file.extend((36 + data.len() as u32).to_le_bytes());
    file.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    file.extend(48_000_u32.to_le_bytes());
    file.extend(96_000_u32.to_le_bytes());
    file.extend(b"\x02\0\x10\0data");
    file.extend((data.len() as u32).to_le_bytes());
    file.extend(data);
    file.into()
}

#[test]
fn a_hero_is_heard_with_its_own_recordings() {
    let file = |name: &str| Node::new(Plan::File(name.to_owned()));
    // Muet au-delà de dix mètres, et une octave plus haut pour soi.
    let mut far = file("low.ogg");
    far.distance = Some(vec![[0.0, 1.0], [10.0, 0.0]]);
    let mut own = file("low.ogg");
    own.pitch = [1200.0, 0.0];
    let dash = Heard {
        own: vec![own],
        others: vec![far],
        pause: None,
        every: None,
    };
    let hero = HeroSounds {
        file: SoundFile {
            format: 1,
            sounds: [("dash".to_owned(), dash)].into(),
        },
        recordings: [("low.ogg".to_owned(), note(200.0, 0.5))].into(),
    };
    let rig = || {
        let mut rig = Rig::new(Profile::Studio, None);
        let voice = Voice(Some(Arc::new(hero.clone())));
        rig.app.insert_resource(voice);
        // Le décodage se fait à part.
        rig.app.update();
        std::thread::sleep(Duration::from_millis(500));
        rig.run(5);
        rig.heard.clear();
        rig
    };
    let crossings = |heard: &[f32]| {
        let left: Vec<f32> = heard.iter().step_by(2).copied().collect();
        left.windows(2)
            .filter(|w| w[0] <= 0.0 && w[1] > 0.0 && w[1] - w[0] > 1e-3)
            .count()
    };
    let heard = crossings(rig().listen(Sound::Dash, None));
    assert!(
        (80..=130).contains(&heard),
        "400 Hz pendant 0,25 s : {heard}"
    );
    let near = sides(rig().listen(Sound::Dash, Some(Vec3::new(0.0, 1.5, -2.0))));
    assert!(near[0] > 1.0, "{near:?}");
    let away = sides(rig().listen(Sound::Dash, Some(Vec3::new(0.0, 1.5, -12.0))));
    assert!(away[0] < 1e-6, "{away:?}");
}
