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
}

impl Recording {
    fn new(data: &[Vec<f32>]) -> Option<Self> {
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
    Recording::new(&audio.data)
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

    #[test]
    fn a_recording_keeps_its_shape_and_its_level() {
        let recording = Recording::new(&[vec![0.0, 0.5, -0.25], vec![0.1; 3]]).unwrap();
        assert_eq!(recording.peak, 0.5);
        let (mut left, mut right) = ([9.0; 4], [9.0; 4]);
        let filled = recording.fill_buffers(&mut [&mut left, &mut right], 1..4, 1);
        assert_eq!(filled, 2);
        assert_eq!(left[0], 9.0);
        assert!((left[1] * recording.peak - 0.5).abs() < 1e-4);
        assert!((left[2] * recording.peak + 0.25).abs() < 1e-4);
        assert_eq!(left[3], 9.0);
        assert!(Recording::new(&[vec![0.0; 4]]).is_none());
    }
}
