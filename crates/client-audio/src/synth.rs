// SPDX-License-Identifier: MIT
//! Sons provisoires, fabriqués par calcul : ils servent tant qu'aucun son n'est
//! importé. Rien ne vient d'un enregistrement.

use crate::Sound;

/// Générateur de bruit, toujours le même : les sons ne changent pas d'un
/// lancement à l'autre.
struct Noise(u32);

impl Noise {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

/// Une couche : une note qui glisse, et du bruit filtré, qui s'éteignent.
#[derive(Clone, Copy)]
struct Layer {
    /// Début, et temps pour perdre 60 dB, en secondes.
    start: f32,
    decay: f32,
    /// Montée, en secondes.
    attack: f32,
    /// Note au début et à la fin, en Hz.
    tone: [f32; 2],
    /// Volume de la note et du bruit.
    level: [f32; 2],
    /// Coupure du bruit, en Hz.
    bright: f32,
}

const LAYER: Layer = Layer {
    start: 0.0,
    decay: 0.1,
    attack: 0.001,
    tone: [200.0, 100.0],
    level: [0.5, 0.5],
    bright: 6000.0,
};

fn layers(sound: Sound) -> Vec<Layer> {
    match sound {
        Sound::Shot => vec![
            Layer {
                decay: 0.09,
                tone: [900.0, 180.0],
                level: [0.35, 0.5],
                bright: 9000.0,
                ..LAYER
            },
            Layer {
                decay: 0.16,
                tone: [140.0, 60.0],
                level: [0.4, 0.1],
                bright: 1200.0,
                ..LAYER
            },
        ],
        Sound::Launch => vec![Layer {
            decay: 0.5,
            attack: 0.01,
            tone: [120.0, 60.0],
            level: [0.4, 0.6],
            bright: 2500.0,
            ..LAYER
        }],
        Sound::Impact => vec![Layer {
            decay: 0.06,
            tone: [1600.0, 700.0],
            level: [0.15, 0.4],
            bright: 7000.0,
            ..LAYER
        }],
        Sound::Hit | Sound::Headshot => {
            let note = if sound == Sound::Hit { 1500.0 } else { 2300.0 };
            vec![Layer {
                decay: 0.09,
                tone: [note, note],
                level: [0.5, 0.05],
                bright: 9000.0,
                ..LAYER
            }]
        }
        Sound::Downed => vec![
            Layer {
                decay: 0.14,
                tone: [900.0, 900.0],
                level: [0.4, 0.0],
                ..LAYER
            },
            Layer {
                start: 0.07,
                decay: 0.22,
                tone: [1350.0, 1350.0],
                level: [0.4, 0.0],
                ..LAYER
            },
        ],
        Sound::Reload => vec![
            Layer {
                decay: 0.05,
                tone: [700.0, 400.0],
                level: [0.15, 0.35],
                bright: 4000.0,
                ..LAYER
            },
            Layer {
                start: 0.22,
                decay: 0.07,
                tone: [420.0, 300.0],
                level: [0.2, 0.4],
                bright: 5000.0,
                ..LAYER
            },
        ],
        Sound::Step | Sound::Sprint | Sound::Sneak | Sound::Jump => vec![Layer {
            decay: 0.08,
            attack: 0.003,
            tone: [110.0, 70.0],
            level: [0.25, 0.3],
            bright: 1400.0,
            ..LAYER
        }],
        Sound::Land => vec![Layer {
            decay: 0.16,
            attack: 0.003,
            tone: [90.0, 45.0],
            level: [0.5, 0.35],
            bright: 1000.0,
            ..LAYER
        }],
        Sound::Dash => vec![Layer {
            decay: 0.3,
            attack: 0.02,
            tone: [500.0, 1500.0],
            level: [0.2, 0.35],
            bright: 6000.0,
            ..LAYER
        }],
        Sound::Rewind | Sound::Return => vec![Layer {
            decay: 1.2,
            attack: 0.25,
            tone: [1400.0, 250.0],
            level: [0.25, 0.15],
            bright: 3000.0,
            ..LAYER
        }],
        Sound::Throw => vec![Layer {
            decay: 0.2,
            attack: 0.02,
            tone: [300.0, 700.0],
            level: [0.2, 0.3],
            bright: 2500.0,
            ..LAYER
        }],
        Sound::Field => vec![Layer {
            decay: 1.5,
            attack: 0.3,
            tone: [220.0, 330.0],
            level: [0.25, 0.05],
            bright: 1200.0,
            ..LAYER
        }],
        Sound::Stick => (0..4)
            .map(|beep| {
                let part = beep as f32 / 4.0;
                Layer {
                    start: part * 0.95,
                    decay: 0.1,
                    tone: [1000.0 + 500.0 * part; 2],
                    level: [0.4, 0.0],
                    ..LAYER
                }
            })
            .collect(),
        Sound::Blast | Sound::Burst => {
            let low = if sound == Sound::Blast { 90.0 } else { 65.0 };
            vec![
                Layer {
                    decay: 0.9,
                    tone: [low, low * 0.4],
                    level: [0.6, 0.35],
                    bright: 900.0,
                    ..LAYER
                },
                Layer {
                    decay: 0.18,
                    tone: [400.0, 80.0],
                    level: [0.2, 0.6],
                    bright: 8000.0,
                    ..LAYER
                },
            ]
        }
    }
}

/// Échantillons d'un son, une voie, à `rate` Hz.
pub fn render(sound: Sound, rate: u32) -> Vec<f32> {
    let rate = rate as f32;
    let layers = layers(sound);
    let length = layers.iter().map(|l| l.start + l.decay).fold(0.0, f32::max);
    let mut out = vec![0.0f32; (length * rate) as usize];
    let mut noise = Noise(0x9E37_79B9 ^ (sound as u32 + 1));
    for layer in layers {
        let first = (layer.start * rate) as usize;
        let count = (layer.decay * rate) as usize;
        let (mut phase, mut low) = (0.0f32, 0.0f32);
        let smooth = 1.0 - (-std::f32::consts::TAU * layer.bright / rate).exp();
        for (index, sample) in out.iter_mut().skip(first).take(count).enumerate() {
            let part = index as f32 / count as f32;
            let tone = layer.tone[0] * (layer.tone[1] / layer.tone[0]).powf(part);
            phase = (phase + tone / rate).fract();
            low += (noise.next() - low) * smooth;
            let rise = (index as f32 / (layer.attack * rate).max(1.0)).min(1.0);
            // −60 dB à la fin, et exactement zéro au dernier échantillon.
            let fall = 10f32.powf(-3.0 * part) * (1.0 - part);
            let wave = (phase * std::f32::consts::TAU).sin() * layer.level[0];
            *sample += (wave + low * layer.level[1]) * rise * fall;
        }
    }
    // Tous au même niveau : le volume se règle à la lecture.
    let peak = out.iter().fold(1e-6f32, |peak, s| peak.max(s.abs()));
    for sample in &mut out {
        *sample *= 0.9 / peak;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sound_is_heard_and_never_clips() {
        for sound in Sound::ALL {
            let samples = render(sound, 48_000);
            let peak = samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
            assert!((0.89..0.91).contains(&peak), "{sound:?} : {peak}");
            // Ni début ni fin brusques : pas de clic.
            assert!(samples[0].abs() < 0.1, "{sound:?}");
            assert!(samples[samples.len() - 1].abs() < 0.01, "{sound:?}");
        }
    }
}
