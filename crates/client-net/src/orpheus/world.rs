// SPDX-License-Identifier: MIT
//! Partie « monde » des frames de partie.
//!
//! Dans la 1.74, après le canal de messages, une frame porte la réplication
//! des entités et le StateScript. Ce format n'est pas encore décodé : face à
//! un vrai ORPHEUS, ces octets sont comptés puis ignorés.
//!
//! Le serveur bouchon y place à la place un **monde synthétique**, écrit pour
//! ce projet, reconnaissable à son en-tête `PBW3` (aligné sur un octet) :
//!
//! ```text
//! "PBW3" ; pas de simulation en µs (u32) ;
//! géométrie de collision où le serveur simule (u64 : empreinte de son
//!   `collision.bin`, 0 = sol plat à y = 0) ;
//! joueur local présent (u8) ; s'il l'est : id (u32), dernière commande
//!   traitée (u32), position (3 f32), vitesse (3 f32), lacet, tangage (f32),
//!   au sol (u8) ;
//! nombre d'entités (u16) ;
//! par entité : id (u32), x, y, z, lacet (f32), skin (u32, 0xFFFFFFFF = base),
//!              longueur du nom de héros (u8), nom (UTF-8)
//! ```
//!
//! Dans l'autre sens, le client ajoute après son canal de messages un bloc
//! de commandes ([`encode_commands`]), seulement face au bouchon (une fois
//! qu'il a reçu un monde synthétique) :
//!
//! ```text
//! "PBC1" ; longueur du nom de héros (u8), nom ; nombre de commandes (u8) ;
//! commandes (promethee_sim::Command, 15 octets chacune), par numéro croissant
//! ```
//!
//! `PBW2` (le même sans la géométrie, donc sol plat) est encore lu.
//!
//! Chaque frame décrit toutes les entités : une entité absente a disparu. Le
//! format suit la frame, perdue ou non ; il n'a pas besoin d'être fiable.
//! Tous les nombres sont petit-boutistes.

use std::collections::BTreeSet;
use std::time::Duration;

use super::game::WorldSink;
use crate::game::{Appearance, Command, EntityId, EntityState, GameEvent, PlayerState};

pub const MAGIC: &[u8; 4] = b"PBW3";
/// Version précédente, sans géométrie de collision.
pub const MAGIC_V2: &[u8; 4] = b"PBW2";
pub const COMMANDS_MAGIC: &[u8; 4] = b"PBC1";
/// Commandes au plus par bloc (les plus récentes non acquittées).
pub const MAX_COMMANDS: usize = 16;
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

/// Joueur local d'une frame synthétique.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SyntheticLocal {
    pub id: EntityId,
    pub acknowledged: u32,
    pub state: PlayerState,
}

/// Encode le monde synthétique (côté bouchon).
pub fn encode(
    tick: Duration,
    collision: u64,
    local: Option<&SyntheticLocal>,
    entities: &[SyntheticEntity],
) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(60 + entities.len() * 40);
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&(tick.as_micros().min(u128::from(u32::MAX)) as u32).to_le_bytes());
    bytes.extend_from_slice(&collision.to_le_bytes());
    match local {
        None => bytes.push(0),
        Some(local) => {
            bytes.push(1);
            bytes.extend_from_slice(&local.id.to_le_bytes());
            bytes.extend_from_slice(&local.acknowledged.to_le_bytes());
            let state = &local.state;
            for value in state
                .position
                .iter()
                .chain(&state.velocity)
                .chain([&state.yaw, &state.pitch])
            {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            let crouch = (state.crouch * 127.0).round() as u8;
            bytes.push(u8::from(state.grounded) | crouch << 1);
        }
    }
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
    /// Empreinte de la géométrie de collision du serveur (0 : sol plat).
    pub collision: u64,
    pub local: Option<SyntheticLocal>,
    pub entities: Vec<SyntheticEntity>,
}

/// Décode un monde synthétique ; `None` si ce n'en est pas un ou s'il est tronqué.
pub fn decode(bytes: &[u8]) -> Option<SyntheticFrame> {
    let (mut reader, v3) = match bytes.strip_prefix(MAGIC.as_slice()) {
        Some(rest) => (Reader(rest), true),
        None => (Reader(bytes.strip_prefix(MAGIC_V2.as_slice())?), false),
    };
    let tick = Duration::from_micros(u64::from(reader.u32()?));
    let collision = if v3 { reader.u64()? } else { 0 };
    let local = match reader.u8()? {
        0 => None,
        1 => {
            let id = reader.u32()?;
            let acknowledged = reader.u32()?;
            let mut values = [0f32; 8];
            for value in &mut values {
                *value = reader.f32()?;
                if !value.is_finite() {
                    return None;
                }
            }
            let flags = reader.u8()?;
            Some(SyntheticLocal {
                id,
                acknowledged,
                state: PlayerState {
                    position: [values[0], values[1], values[2]],
                    velocity: [values[3], values[4], values[5]],
                    yaw: values[6],
                    pitch: values[7],
                    // Au sol : bit 0 ; accroupi : les sept autres.
                    grounded: flags & 1 != 0,
                    crouch: f32::from(flags >> 1) / 127.0,
                },
            })
        }
        _ => return None,
    };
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
            state: EntityState {
                position,
                yaw,
                crouch: 0.0,
            },
        });
    }
    Some(SyntheticFrame {
        tick,
        collision,
        local,
        entities,
    })
}

/// Bloc de commandes du client (`PBC1`).
#[derive(Clone, Debug, PartialEq)]
pub struct CommandBlock {
    pub hero: String,
    pub commands: Vec<Command>,
}

/// Encode le bloc de commandes (côté client) : les plus anciennes non
/// acquittées d'abord, pour que le serveur avance sans trou.
pub fn encode_commands(hero: &str, commands: &[Command]) -> Vec<u8> {
    let commands = &commands[..commands.len().min(MAX_COMMANDS)];
    let name = &hero.as_bytes()[..hero.len().min(u8::MAX as usize)];
    let mut bytes = Vec::with_capacity(6 + name.len() + commands.len() * Command::SIZE);
    bytes.extend_from_slice(COMMANDS_MAGIC);
    bytes.push(name.len() as u8);
    bytes.extend_from_slice(name);
    bytes.push(commands.len() as u8);
    for command in commands {
        bytes.extend_from_slice(&command.to_bytes());
    }
    bytes
}

/// Décode le bloc de commandes (côté bouchon) ; `None` s'il est absent ou invalide.
pub fn decode_commands(bytes: &[u8]) -> Option<CommandBlock> {
    let mut reader = Reader(bytes.strip_prefix(COMMANDS_MAGIC.as_slice())?);
    let length = usize::from(reader.u8()?);
    let hero = std::str::from_utf8(reader.take(length)?).ok()?.to_owned();
    let count = usize::from(reader.u8()?);
    if count > MAX_COMMANDS {
        return None;
    }
    let commands = (0..count)
        .map(|_| Command::from_bytes(reader.take(Command::SIZE)?.try_into().ok()?))
        .collect::<Option<Vec<_>>>()?;
    Some(CommandBlock { hero, commands })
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
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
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
    collision: Option<u64>,
    known: BTreeSet<EntityId>,
    appearances: std::collections::BTreeMap<EntityId, Appearance>,
}

impl WorldDecoder {
    /// Une frame synthétique a été reçue : le serveur est le bouchon, on
    /// peut lui envoyer nos commandes.
    pub fn synthetic_server(&self) -> bool {
        self.tick.is_some()
    }

    fn synthetic(&mut self, frame: u32, world: SyntheticFrame) {
        if self.tick != Some(world.tick) && !world.tick.is_zero() {
            self.tick = Some(world.tick);
            self.events
                .push(GameEvent::SimulationRate { tick: world.tick });
        }
        if self.collision != Some(world.collision) {
            self.collision = Some(world.collision);
            self.events.push(GameEvent::WorldGeometry {
                collision: world.collision,
            });
        }
        if let Some(local) = world.local {
            self.events.push(GameEvent::LocalPlayer {
                id: local.id,
                acknowledged: local.acknowledged,
                state: local.state,
                weapon: None,
            });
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
                crouch: 0.0,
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
        let local = SyntheticLocal {
            id: 1001,
            acknowledged: 99,
            state: PlayerState {
                position: [1.0, 0.5, -2.0],
                velocity: [0.0, -3.0, 5.5],
                yaw: 0.25,
                pitch: -0.1,
                grounded: false,
                crouch: 1.0,
            },
        };
        let bytes = encode(Duration::from_millis(8), 0x1234, Some(&local), &entities);
        let frame = decode(&bytes).unwrap();
        assert_eq!(frame.tick, Duration::from_millis(8));
        assert_eq!(frame.collision, 0x1234);
        assert_eq!(frame.local, Some(local));
        assert_eq!(frame.entities, entities);
        assert_eq!(
            decode(&encode(Duration::from_millis(8), 0, None, &[]))
                .unwrap()
                .local,
            None
        );
        // PBW2 (sans géométrie) : sol plat.
        let mut v2 = bytes[..8].to_vec();
        v2[..4].copy_from_slice(MAGIC_V2);
        v2.extend_from_slice(&bytes[16..]);
        let old = decode(&v2).unwrap();
        assert_eq!((old.collision, old.local), (0, Some(local)));
        assert!(decode(b"monde non decode").is_none());
        assert!(decode(&bytes[..bytes.len() - 1]).is_none());
    }

    #[test]
    fn command_blocks_start_with_the_oldest_commands() {
        let commands: Vec<Command> = (0..20)
            .map(|sequence| Command {
                sequence,
                forward: 127,
                ..Command::default()
            })
            .collect();
        let block = decode_commands(&encode_commands("soldier-76", &commands)).unwrap();
        assert_eq!(block.hero, "soldier-76");
        assert_eq!(block.commands, commands[..MAX_COMMANDS]);
        assert!(
            decode_commands(b"PBC1\x00\x11").is_none(),
            "trop de commandes"
        );
        assert!(decode_commands(b"rien").is_none());
    }

    #[test]
    fn decoder_emits_rate_spawns_moves_and_despawns() {
        let mut decoder = WorldDecoder::default();
        let frame =
            |entities: &[SyntheticEntity]| encode(Duration::from_millis(16), 0, None, entities);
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
                yaw: 0.5,
                crouch: 0.0,
            }
        }));
        assert_eq!((decoder.ignored_frames, decoder.ignored_bytes), (1, 10));
    }
}
