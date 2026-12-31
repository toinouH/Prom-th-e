// SPDX-License-Identifier: MIT
//! Enregistrements d'un héros : décodés à part, au démarrage, et gardés sur
//! seize bits.

use std::collections::HashMap;
use std::io::Cursor;
use std::num::{NonZeroU32, NonZeroUsize};
use std::ops::Range;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

use bevy_seedling::firewheel::sample_resource::{SampleResource, SampleResourceInfo};
use symphonium::DecodeConfig;
use symphonium::cache::SymphoniumCache;

use crate::HeroSounds;

/// Un enregistrement ramené à pleine échelle : deux fois moins de mémoire
/// qu'en flottants, sans perte audible.
pub struct Recording {
    channels: Vec<Vec<i16>>,
    /// Ce qu'il faut lui rendre : son plus fort échantillon.
    pub peak: f32,
    /// Force ressentie : celle de ses 50 ms les plus fortes.
    pub loud: f32,
}

/// Hauteur, en Hz, sous laquelle un son s'entend de moins en moins.
const RUMBLE: f32 = 150.0;

/// Force d'un son : la plus forte de ses tranches de 50 ms, toutes voies
/// comprises. L'oreille est presque sourde au grondement : il compte peu.
fn loudness(data: &[Vec<f32>], rate: NonZeroU32) -> f32 {
    let slice = (rate.get() / 20).max(1) as usize;
    let loudest = data.iter().map(|channel| {
        // Deux passe-haut du premier ordre.
        let keep = 1.0 / (1.0 + std::f32::consts::TAU * RUMBLE / rate.get() as f32);
        let mut stages = [[0.0_f32; 2]; 2];
        let mut ear = |sample: f32| {
            stages.iter_mut().fold(sample, |now, [last, out]| {
                *out = keep * (*out + now - *last);
                *last = now;
                *out
            })
        };
        let powers = channel
            .chunks(slice)
            .map(|chunk| chunk.iter().map(|s| ear(*s).powi(2)).sum::<f32>());
        powers.fold(0.0, f32::max) / slice as f32
    });
    (loudest.sum::<f32>() / data.len().max(1) as f32).sqrt()
}

impl Recording {
    fn new(data: &[Vec<f32>], rate: NonZeroU32) -> Option<Self> {
        let peak = data
            .iter()
            .flatten()
            .fold(0.0, |peak: f32, s| peak.max(s.abs()));
        if !peak.is_finite() || peak <= 0.0 || data.len() > 8 {
            return None;
        }
        let scale = f32::from(i16::MAX) / peak;
        let pack = |channel: &Vec<f32>| channel.iter().map(|s| (s * scale) as i16).collect();
        Some(Self {
            channels: data.iter().map(pack).collect(),
            peak,
            loud: loudness(data, rate),
        })
    }
}

impl SampleResourceInfo for Recording {
    fn num_channels(&self) -> NonZeroUsize {
        NonZeroUsize::new(self.channels.len()).unwrap_or(NonZeroUsize::MIN)
    }

    fn len_frames(&self) -> u64 {
        self.channels.first().map_or(0, Vec::len) as u64
    }
}

impl SampleResource for Recording {
    fn fill_buffers(&self, out: &mut [&mut [f32]], range: Range<usize>, start: u64) -> usize {
        let start = usize::try_from(start).unwrap_or(usize::MAX);
        let mut filled = 0;
        for (out, channel) in out.iter_mut().zip(&self.channels) {
            let from = channel.get(start..).unwrap_or_default();
            let out = &mut out[range.clone()];
            filled = out.len().min(from.len());
            for (out, from) in out.iter_mut().zip(from) {
                *out = f32::from(*from) / f32::from(i16::MAX);
            }
        }
        filled
    }
}

fn decode(bytes: &Arc<[u8]>, rate: NonZeroU32, cache: &SymphoniumCache) -> Option<Recording> {
    let source = Box::new(Cursor::new(bytes.clone()));
    let probed = symphonium::probe_from_source(source, None, None).ok()?;
    let config = DecodeConfig::default();
    let audio = symphonium::decode_f32(probed, &config, Some(rate), Some(cache), None).ok()?;
    Recording::new(&audio.data, rate)
}

/// Décodage en cours.
pub type Decoding = Mutex<Receiver<HashMap<String, Recording>>>;

/// Décode tout dans un fil à part : le jeu démarre sans attendre.
pub fn start(sounds: Arc<HeroSounds>, rate: NonZeroU32) -> Decoding {
    let (send, receive) = channel();
    std::thread::spawn(move || {
        let cache = SymphoniumCache::new();
        let decoded = sounds
            .recordings
            .iter()
            .filter_map(|(name, bytes)| Some((name.clone(), decode(bytes, rate, &cache)?)));
        // Personne n'attend plus : le jeu se ferme.
        let _ = send.send(decoded.collect());
    });
    Mutex::new(receive)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: NonZeroU32 = NonZeroU32::new(48_000).unwrap();

    #[test]
    fn a_click_is_less_loud_than_a_note() {
        let mut click = vec![0.0; 9600];
        click[5] = 1.0;
        let note: Vec<f32> = (0..9600).map(|i| (i as f32 * 0.1).sin()).collect();
        let [click, note] = [click, note].map(|data| loudness(&[data], RATE));
        assert!((note - 0.68).abs() < 0.05 && click < 0.05, "{click} {note}");
        let hum = (0..9600).map(|i| (i as f32 * 0.004).sin()).collect();
        assert!(loudness(&[hum], RATE) < note / 10.0, "30 Hz");
    }

    #[test]
    fn a_recording_keeps_its_shape_and_its_level() {
        let recording = Recording::new(&[vec![0.0, 0.5, -0.25], vec![0.1; 3]], RATE).unwrap();
        assert_eq!(recording.peak, 0.5);
        let (mut left, mut right) = ([9.0; 4], [9.0; 4]);
        let filled = recording.fill_buffers(&mut [&mut left, &mut right], 1..4, 1);
        assert_eq!(filled, 2);
        assert_eq!(left[0], 9.0);
        assert!((left[1] * recording.peak - 0.5).abs() < 1e-4);
        assert!((left[2] * recording.peak + 0.25).abs() < 1e-4);
        assert_eq!(left[3], 9.0);
        assert!(Recording::new(&[vec![0.0; 4]], RATE).is_none());
    }
}
