// SPDX-License-Identifier: MIT
//! Partie « monde » des frames de partie.
//!
//! Dans la 1.74, après le canal de messages, une frame porte la réplication
//! des entités et le StateScript. Ce format n'est pas encore décodé : face à
//! un vrai ORPHEUS, ces octets sont comptés puis ignorés.
//!
//! Le serveur bouchon y place à la place un **monde synthétique**, écrit pour
//! ce projet, reconnaissable à son en-tête `PBW1` (aligné sur un octet) :
//!
//! ```text
//! "PBW1" ; pas de simulation en µs (u32) ; nombre d'entités (u16) ;
//! par entité : id (u32), x, y, z, lacet (f32), skin (u32, 0xFFFFFFFF = base),
//!              longueur du nom de héros (u8), nom (UTF-8)
//! ```
//!
//! Chaque frame décrit toutes les entités : une entité absente a disparu. Le
//! format suit la frame, perdue ou non ; il n'a pas besoin d'être fiable.
//! Tous les nombres sont petit-boutistes.

use std::collections::BTreeSet;
use std::time::Duration;

use super::game::WorldSink;
use crate::game::{Appearance, EntityId, EntityState, GameEvent};

pub const MAGIC: &[u8; 4] = b"PBW1";
/// Skin « de base » dans le format.
pub const BASE_SKIN: u32 = u32::MAX;
/// Entités au plus par frame.
pub const MAX_ENTITIES: usize = 256;

/// Entité d'une frame synthétique.
#[derive(Clone, Debug, PartialEq)]
pub struct SyntheticEntity {
    pub id: EntityId,
    pub appearance: Appearance,
    pub state: EntityState,
}

/// Encode le monde synthétique (côté bouchon).
pub fn encode(tick: Duration, entities: &[SyntheticEntity]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(10 + entities.len() * 40);
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&(tick.as_micros().min(u128::from(u32::MAX)) as u32).to_le_bytes());
    let count = entities.len().min(MAX_ENTITIES);
    bytes.extend_from_slice(&(count as u16).to_le_bytes());
    for entity in &entities[..count] {
        bytes.extend_from_slice(&entity.id.to_le_bytes());
        for value in entity.state.position.iter().chain([&entity.state.yaw]) {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&entity.appearance.skin.unwrap_or(BASE_SKIN).to_le_bytes());
        let name = entity.appearance.hero.as_bytes();
        let length = name.len().min(u8::MAX as usize);
        bytes.push(length as u8);
        bytes.extend_from_slice(&name[..length]);
    }
    bytes
}

/// Frame synthétique décodée.
#[derive(Clone, Debug, PartialEq)]
pub struct SyntheticFrame {
    pub tick: Duration,
    pub entities: Vec<SyntheticEntity>,
}

/// Décode un monde synthétique ; `None` si ce n'en est pas un ou s'il est tronqué.
pub fn decode(bytes: &[u8]) -> Option<SyntheticFrame> {
    let mut reader = Reader(bytes.strip_prefix(MAGIC.as_slice())?);
    let tick = Duration::from_micros(u64::from(reader.u32()?));
    let count = usize::from(reader.u16()?);
    if count > MAX_ENTITIES {
        return None;
    }
    let mut entities = Vec::with_capacity(count);
    for _ in 0..count {
        let id = reader.u32()?;
        let position = [reader.f32()?, reader.f32()?, reader.f32()?];
        let yaw = reader.f32()?;
        if !position.iter().all(|v| v.is_finite()) || !yaw.is_finite() {
            return None;
        }
        let skin = reader.u32()?;
        let length = usize::from(reader.u8()?);
        let hero = std::str::from_utf8(reader.take(length)?).ok()?.to_owned();
        entities.push(SyntheticEntity {
            id,
            appearance: Appearance {
                hero,
                skin: (skin != BASE_SKIN).then_some(skin),
            },
            state: EntityState { position, yaw },
        });
    }
    Some(SyntheticFrame { tick, entities })
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(count)?;
        self.0 = tail;
        Some(head)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn f32(&mut self) -> Option<f32> {
        Some(f32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
}

/// Lit le monde des frames : synthétique s'il porte `PBW1`, sinon compté et
/// ignoré (la réplication de la 1.74 n'est pas encore décodée).
#[derive(Debug, Default)]
pub struct WorldDecoder {
    /// Événements de jeu en attente.
    pub events: Vec<GameEvent>,
    /// Frames et octets non décodés.
    pub ignored_frames: u64,
    pub ignored_bytes: u64,
    tick: Option<Duration>,
    known: BTreeSet<EntityId>,
    appearances: std::collections::BTreeMap<EntityId, Appearance>,
}

impl WorldDecoder {
    fn synthetic(&mut self, frame: u32, world: SyntheticFrame) {
        if self.tick != Some(world.tick) && !world.tick.is_zero() {
            self.tick = Some(world.tick);
            self.events
                .push(GameEvent::SimulationRate { tick: world.tick });
        }
        let mut present = BTreeSet::new();
        for entity in world.entities {
            present.insert(entity.id);
            if self.appearances.get(&entity.id) != Some(&entity.appearance) {
                self.appearances
                    .insert(entity.id, entity.appearance.clone());
                self.events.push(GameEvent::EntitySpawned {
                    id: entity.id,
                    appearance: entity.appearance,
                });
            }
            self.events.push(GameEvent::EntityMoved {
                id: entity.id,
                tick: frame,
                state: entity.state,
            });
        }
        for gone in self.known.difference(&present) {
            self.appearances.remove(gone);
            self.events.push(GameEvent::EntityDespawned { id: *gone });
        }
        self.known = present;
    }
}

impl WorldSink for WorldDecoder {
    fn world(&mut self, frame: u32, data: &[u8], bit: usize) {
        let start = bit.div_ceil(8).min(data.len());
        match decode(&data[start..]) {
            Some(world) => self.synthetic(frame, world),
            None => {
                self.ignored_frames += 1;
                self.ignored_bytes += (data.len() - start) as u64;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bot(id: EntityId, x: f32) -> SyntheticEntity {
        SyntheticEntity {
            id,
            appearance: Appearance {
                hero: "mannequin".into(),
                skin: None,
            },
            state: EntityState {
                position: [x, 0.0, 1.0],
                yaw: 0.5,
            },
        }
    }

    #[test]
    fn round_trips_and_rejects_foreign_or_truncated_data() {
        let entities = vec![bot(1, 2.0), {
            let mut skinned = bot(2, -1.0);
            skinned.appearance.skin = Some(7);
            skinned
        }];
        let bytes = encode(Duration::from_millis(8), &entities);
        let frame = decode(&bytes).unwrap();
        assert_eq!(frame.tick, Duration::from_millis(8));
        assert_eq!(frame.entities, entities);
        assert!(decode(b"monde non decode").is_none());
        assert!(decode(&bytes[..bytes.len() - 1]).is_none());
    }

    #[test]
    fn decoder_emits_rate_spawns_moves_and_despawns() {
        let mut decoder = WorldDecoder::default();
        let frame = |entities: &[SyntheticEntity]| encode(Duration::from_millis(16), entities);
        decoder.world(10, &frame(&[bot(1, 0.0), bot(2, 1.0)]), 0);
        decoder.world(11, &frame(&[bot(1, 0.5)]), 0);
        decoder.world(12, b"\x01monde 1.74", 8);
        let events = std::mem::take(&mut decoder.events);
        assert_eq!(
            events[0],
            GameEvent::SimulationRate {
                tick: Duration::from_millis(16)
            }
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, GameEvent::EntitySpawned { .. }))
                .count(),
            2,
            "une seule apparition par entité"
        );
        assert!(events.contains(&GameEvent::EntityDespawned { id: 2 }));
        assert!(events.contains(&GameEvent::EntityMoved {
            id: 1,
            tick: 11,
            state: EntityState {
                position: [0.5, 0.0, 1.0],
                yaw: 0.5
            }
        }));
        assert_eq!((decoder.ignored_frames, decoder.ignored_bytes), (1, 10));
    }
}
