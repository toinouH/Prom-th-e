// SPDX-License-Identifier: MIT
//! Protocole natif de Prométhée, version 6 (v1 : armes, tirs, points de
//! vie ; v2 : capacités des héros, roquettes ; v5 : capacité ultime ;
//! v6 : visée automatique, points de vie du
//! joueur, robots armés, champs de soins).
//!
//! Chaque message est un datagramme UDP autonome : l'en-tête `PRM`, la
//! version du protocole, le type du message, puis ses champs en petit-boutiste.
//! Rien n'est fiable ni chiffré : les messages qui comptent sont
//! renvoyés (`Hello` jusqu'au `Welcome`, commandes jusqu'à leur acquittement)
//! et chaque `Snapshot` porte l'état complet, avec les derniers tirs (répétés
//! quelques fois, numérotés).
//!
//! Client → serveur : [`ClientMessage`] ; serveur → client : [`ServerMessage`].
//! Les deux côtés partagent ce code et la simulation (`promethee-sim`).

#[cfg(not(target_arch = "wasm32"))]
pub mod udp;

use promethee_sim::abilities::{AbilityState, SLOTS};
use promethee_sim::combat::{Hit, Shot, ShotKind, WeaponState};
use promethee_sim::{Command, PlayerState};

/// En-tête de chaque datagramme.
pub const MAGIC: [u8; 3] = *b"PRM";
/// Version du protocole ; un pair d'une autre version est refusé.
pub const VERSION: u8 = 6;
/// Port UDP par défaut du serveur.
pub const DEFAULT_PORT: u16 = 7777;
/// Taille maximale d'un datagramme, proche d'un MTU Internet prudent.
pub const MAX_DATAGRAM: usize = 1200;
/// Commandes au plus par message `Commands`.
pub const MAX_COMMANDS: usize = 56;
/// Tirs au plus par `Snapshot`.
pub const MAX_SHOTS: usize = 8;
/// Longueur maximale d'un nom de joueur, en octets UTF-8.
pub const MAX_NAME: usize = 32;
/// Longueur maximale d'un nom de héros (nom de paquet, ASCII).
pub const MAX_HERO: usize = 64;
/// Longueur maximale d'un texte (nom de carte, raison), en octets UTF-8.
pub const MAX_TEXT: usize = 200;

const HEADER: usize = 5;

/// Identifiant d'entité attribué par le serveur.
pub type EntityId = u32;

/// Message du client.
#[derive(Clone, Debug, PartialEq)]
pub enum ClientMessage {
    /// Demande d'entrée en partie, renvoyée jusqu'au `Welcome`.
    Hello { name: String, hero: String },
    /// Commandes non encore acquittées, dans l'ordre (au plus
    /// [`MAX_COMMANDS`]) ; le serveur ignore celles déjà traitées.
    Commands(Vec<Command>),
    /// Mesure de l'aller-retour ; le serveur renvoie `Pong` avec le même `id`.
    Ping { id: u32 },
    /// Départ du joueur.
    Bye,
}

/// Une entité d'un `Snapshot`.
#[derive(Clone, Debug, PartialEq)]
pub struct EntitySnapshot {
    pub id: EntityId,
    /// Nom du héros, celui de son dossier `resources/heroes/<nom>/`.
    pub hero: String,
    pub position: [f32; 3],
    pub yaw: f32,
    /// Accroupi, de 0 à 1 (transmis sur un octet).
    pub crouch: f32,
    /// Points de vie ; 0 : à terre.
    pub health: u16,
    /// Points de vie au plus ; 0 : l'entité ne peut pas être touchée.
    pub max_health: u16,
}

/// Message du serveur.
#[derive(Clone, Debug, PartialEq)]
pub enum ServerMessage {
    /// Entrée acceptée.
    Welcome {
        /// Entité du joueur.
        player: EntityId,
        /// Pas de simulation, en microsecondes.
        tick_us: u32,
        /// Empreinte de la géométrie de collision (`CollisionMesh::checksum`),
        /// 0 pour un sol plat.
        collision: u64,
        /// Nom de la carte (dossier `resources/maps/<nom>/`), vide sans carte.
        map: String,
    },
    /// Entrée refusée.
    Reject { reason: String },
    /// État complet au tick `tick` du serveur.
    Snapshot {
        tick: u32,
        /// Dernière commande du joueur traitée (0 : aucune).
        acknowledged: u32,
        /// État du joueur après cette commande.
        local: PlayerState,
        /// Arme du joueur après cette commande.
        weapon: WeaponState,
        /// Capacités du joueur après cette commande.
        abilities: AbilityState,
        /// Derniers tirs, les siens et ceux des autres (au plus
        /// [`MAX_SHOTS`]).
        shots: Vec<Shot>,
        entities: Vec<EntitySnapshot>,
    },
    /// Réponse à `Ping`.
    Pong { id: u32 },
    /// Le serveur ferme la connexion.
    Bye { reason: String },
}

/// Datagramme illisible.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// Pas l'en-tête `PRM`.
    NotPrometheus,
    /// Autre version du protocole.
    Version(u8),
    /// Type de message inconnu.
    Kind(u8),
    /// Message tronqué, trop long, ou champ invalide.
    Malformed(&'static str),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotPrometheus => write!(f, "datagramme étranger au protocole Prométhée"),
            Self::Version(v) => write!(f, "protocole Prométhée v{v}, v{VERSION} attendu"),
            Self::Kind(k) => write!(f, "type de message {k} inconnu"),
            Self::Malformed(what) => write!(f, "message invalide : {what}"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Message trop grand pour un datagramme.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TooLarge {
    pub size: usize,
}

impl std::fmt::Display for TooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "message de {} octets, maximum {MAX_DATAGRAM}", self.size)
    }
}

impl std::error::Error for TooLarge {}

mod kind {
    pub const HELLO: u8 = 1;
    pub const COMMANDS: u8 = 2;
    pub const PING: u8 = 3;
    pub const BYE: u8 = 4;
    pub const WELCOME: u8 = 16;
    pub const REJECT: u8 = 17;
    pub const SNAPSHOT: u8 = 18;
    pub const PONG: u8 = 19;
    pub const SERVER_BYE: u8 = 20;
}

struct Writer(Vec<u8>);

impl Writer {
    fn new(kind: u8) -> Self {
        let mut bytes = Vec::with_capacity(64);
        bytes.extend_from_slice(&MAGIC);
        bytes.push(VERSION);
        bytes.push(kind);
        Self(bytes)
    }
    fn u8(&mut self, value: u8) {
        self.0.push(value);
    }
    fn u16(&mut self, value: u16) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn u32(&mut self, value: u32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn u64(&mut self, value: u64) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn f32(&mut self, value: f32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    /// Texte tronqué à `max` octets, sur une limite de caractère.
    fn text(&mut self, text: &str, max: usize) {
        let mut end = text.len().min(max).min(u8::MAX as usize);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.u8(end as u8);
        self.0.extend_from_slice(&text.as_bytes()[..end]);
    }
    fn state(&mut self, state: &PlayerState) {
        for v in state.position.iter().chain(&state.velocity) {
            self.f32(*v);
        }
        self.f32(state.yaw);
        self.f32(state.pitch);
        self.u8(u8::from(state.grounded));
        self.f32(state.crouch);
    }
    fn abilities(&mut self, state: &AbilityState) {
        for slot in &state.slots {
            self.u8(slot.charges);
            self.f32(slot.recharge);
        }
        self.u16(state.held);
        self.f32(state.charge);
        self.f32(state.rewind);
        self.f32(state.visor);
        self.f32(state.hurt);
    }
    fn vector(&mut self, value: [f32; 3]) {
        for v in value {
            self.f32(v);
        }
    }
    fn shot(&mut self, shot: &Shot) {
        self.u32(shot.number);
        self.u8(match shot.kind {
            ShotKind::Bullet => 0,
            ShotKind::Launch => 1,
            ShotKind::Blast => 2,
            ShotKind::Splash => 3,
            ShotKind::Throw => 4,
            ShotKind::Stick => 5,
            ShotKind::Burst => 6,
            ShotKind::Shard => 7,
            ShotKind::Bolt => 8,
            ShotKind::Strike => 9,
            ShotKind::Field => 10,
        });
        self.u32(shot.shooter);
        self.vector(shot.from);
        self.vector(shot.to);
        self.vector(shot.normal);
        // Sans cible touchée, les champs suivants sont nuls.
        let hit = shot.hit;
        self.u8(hit.map_or(0, |h| 1 | u8::from(h.head) << 1 | u8::from(h.killed) << 2));
        self.u32(hit.map_or(0, |h| h.target));
        self.u16(hit.map_or(0, |h| h.damage));
    }
    fn finish(self) -> Result<Vec<u8>, TooLarge> {
        if self.0.len() > MAX_DATAGRAM {
            Err(TooLarge { size: self.0.len() })
        } else {
            Ok(self.0)
        }
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], DecodeError> {
        if self.0.len() < n {
            return Err(DecodeError::Malformed("tronqué"));
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }
    fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, DecodeError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32, DecodeError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn u64(&mut self) -> Result<u64, DecodeError> {
        let lo = u64::from(self.u32()?);
        let hi = u64::from(self.u32()?);
        Ok(lo | (hi << 32))
    }
    fn f32(&mut self) -> Result<f32, DecodeError> {
        let value = f32::from_bits(self.u32()?);
        if value.is_finite() {
            Ok(value)
        } else {
            Err(DecodeError::Malformed("nombre non fini"))
        }
    }
    fn text(&mut self, max: usize) -> Result<String, DecodeError> {
        let len = usize::from(self.u8()?);
        if len > max {
            return Err(DecodeError::Malformed("texte trop long"));
        }
        String::from_utf8(self.take(len)?.to_vec()).map_err(|_| DecodeError::Malformed("UTF-8"))
    }
    fn state(&mut self) -> Result<PlayerState, DecodeError> {
        let mut values = [0.0; 6];
        for v in &mut values {
            *v = self.f32()?;
        }
        Ok(PlayerState {
            position: [values[0], values[1], values[2]],
            velocity: [values[3], values[4], values[5]],
            yaw: self.f32()?,
            pitch: self.f32()?,
            grounded: self.u8()? != 0,
            crouch: self.f32()?.clamp(0.0, 1.0),
        })
    }
    fn abilities(&mut self) -> Result<AbilityState, DecodeError> {
        let mut state = AbilityState::default();
        for slot in &mut state.slots {
            slot.charges = self.u8()?;
            slot.recharge = self.f32()?;
        }
        state.held = self.u16()?;
        state.charge = self.f32()?;
        state.rewind = self.f32()?;
        state.visor = self.f32()?;
        state.hurt = self.f32()?;
        Ok(state)
    }
    fn vector(&mut self) -> Result<[f32; 3], DecodeError> {
        Ok([self.f32()?, self.f32()?, self.f32()?])
    }
    fn shot(&mut self) -> Result<Shot, DecodeError> {
        Ok(Shot {
            number: self.u32()?,
            kind: match self.u8()? {
                0 => ShotKind::Bullet,
                1 => ShotKind::Launch,
                2 => ShotKind::Blast,
                3 => ShotKind::Splash,
                4 => ShotKind::Throw,
                5 => ShotKind::Stick,
                6 => ShotKind::Burst,
                7 => ShotKind::Shard,
                8 => ShotKind::Bolt,
                9 => ShotKind::Strike,
                10 => ShotKind::Field,
                _ => return Err(DecodeError::Malformed("type de tir")),
            },
            shooter: self.u32()?,
            from: self.vector()?,
            to: self.vector()?,
            normal: self.vector()?,
            hit: {
                let flags = self.u8()?;
                let (target, damage) = (self.u32()?, self.u16()?);
                (flags & 1 != 0).then_some(Hit {
                    target,
                    damage,
                    head: flags & 2 != 0,
                    killed: flags & 4 != 0,
                })
            },
        })
    }
    fn end(&self) -> Result<(), DecodeError> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(DecodeError::Malformed("octets en trop"))
        }
    }
}

/// En-tête : renvoie le type du message et le reste.
fn header(datagram: &[u8]) -> Result<(u8, Reader<'_>), DecodeError> {
    if datagram.len() < HEADER || datagram[..3] != MAGIC {
        return Err(DecodeError::NotPrometheus);
    }
    if datagram[3] != VERSION {
        return Err(DecodeError::Version(datagram[3]));
    }
    Ok((datagram[4], Reader(&datagram[HEADER..])))
}

impl ClientMessage {
    pub fn encode(&self) -> Result<Vec<u8>, TooLarge> {
        let mut w;
        match self {
            Self::Hello { name, hero } => {
                w = Writer::new(kind::HELLO);
                w.text(name, MAX_NAME);
                w.text(hero, MAX_HERO);
            }
            Self::Commands(commands) => {
                w = Writer::new(kind::COMMANDS);
                let commands = &commands[..commands.len().min(MAX_COMMANDS)];
                w.u8(commands.len() as u8);
                for command in commands {
                    w.0.extend_from_slice(&command.to_bytes());
                }
            }
            Self::Ping { id } => {
                w = Writer::new(kind::PING);
                w.u32(*id);
            }
            Self::Bye => w = Writer::new(kind::BYE),
        }
        w.finish()
    }

    pub fn decode(datagram: &[u8]) -> Result<Self, DecodeError> {
        let (kind, mut r) = header(datagram)?;
        let message = match kind {
            kind::HELLO => Self::Hello {
                name: r.text(MAX_NAME)?,
                hero: r.text(MAX_HERO)?,
            },
            kind::COMMANDS => {
                let count = usize::from(r.u8()?);
                if count > MAX_COMMANDS {
                    return Err(DecodeError::Malformed("trop de commandes"));
                }
                let mut commands = Vec::with_capacity(count);
                for _ in 0..count {
                    let bytes: &[u8; Command::SIZE] = r
                        .take(Command::SIZE)?
                        .try_into()
                        .map_err(|_| DecodeError::Malformed("commande"))?;
                    commands.push(
                        Command::from_bytes(bytes)
                            .ok_or(DecodeError::Malformed("angle non fini"))?,
                    );
                }
                Self::Commands(commands)
            }
            kind::PING => Self::Ping { id: r.u32()? },
            kind::BYE => Self::Bye,
            other => return Err(DecodeError::Kind(other)),
        };
        r.end()?;
        Ok(message)
    }
}

impl ServerMessage {
    pub fn encode(&self) -> Result<Vec<u8>, TooLarge> {
        let mut w;
        match self {
            Self::Welcome {
                player,
                tick_us,
                collision,
                map,
            } => {
                w = Writer::new(kind::WELCOME);
                w.u32(*player);
                w.u32(*tick_us);
                w.u64(*collision);
                w.text(map, MAX_TEXT);
            }
            Self::Reject { reason } => {
                w = Writer::new(kind::REJECT);
                w.text(reason, MAX_TEXT);
            }
            Self::Snapshot {
                tick,
                acknowledged,
                local,
                weapon,
                abilities,
                shots,
                entities,
            } => {
                w = Writer::new(kind::SNAPSHOT);
                w.u32(*tick);
                w.u32(*acknowledged);
                w.state(local);
                w.u8(weapon.ammo);
                w.f32(weapon.cooldown);
                w.f32(weapon.reload);
                w.f32(weapon.rockets);
                w.abilities(abilities);
                let shots = &shots[..shots.len().min(MAX_SHOTS)];
                w.u8(shots.len() as u8);
                for shot in shots {
                    w.shot(shot);
                }
                w.u16(u16::try_from(entities.len()).unwrap_or(u16::MAX));
                for entity in entities.iter().take(u16::MAX as usize) {
                    w.u32(entity.id);
                    w.text(&entity.hero, MAX_HERO);
                    w.vector(entity.position);
                    w.f32(entity.yaw);
                    w.u8((entity.crouch * 255.0).round() as u8);
                    w.u16(entity.health);
                    w.u16(entity.max_health);
                }
            }
            Self::Pong { id } => {
                w = Writer::new(kind::PONG);
                w.u32(*id);
            }
            Self::Bye { reason } => {
                w = Writer::new(kind::SERVER_BYE);
                w.text(reason, MAX_TEXT);
            }
        }
        w.finish()
    }

    pub fn decode(datagram: &[u8]) -> Result<Self, DecodeError> {
        let (kind, mut r) = header(datagram)?;
        let message = match kind {
            kind::WELCOME => Self::Welcome {
                player: r.u32()?,
                tick_us: r.u32()?,
                collision: r.u64()?,
                map: r.text(MAX_TEXT)?,
            },
            kind::REJECT => Self::Reject {
                reason: r.text(MAX_TEXT)?,
            },
            kind::SNAPSHOT => {
                let tick = r.u32()?;
                let acknowledged = r.u32()?;
                let local = r.state()?;
                let weapon = WeaponState {
                    ammo: r.u8()?,
                    cooldown: r.f32()?,
                    reload: r.f32()?,
                    rockets: r.f32()?,
                };
                let abilities = r.abilities()?;
                let count = usize::from(r.u8()?);
                if count > MAX_SHOTS {
                    return Err(DecodeError::Malformed("trop de tirs"));
                }
                let mut shots = Vec::with_capacity(count);
                for _ in 0..count {
                    shots.push(r.shot()?);
                }
                let count = usize::from(r.u16()?);
                let mut entities = Vec::with_capacity(count.min(MAX_DATAGRAM / 25));
                for _ in 0..count {
                    entities.push(EntitySnapshot {
                        id: r.u32()?,
                        hero: r.text(MAX_HERO)?,
                        position: r.vector()?,
                        yaw: r.f32()?,
                        crouch: f32::from(r.u8()?) / 255.0,
                        health: r.u16()?,
                        max_health: r.u16()?,
                    });
                }
                Self::Snapshot {
                    tick,
                    acknowledged,
                    local,
                    weapon,
                    abilities,
                    shots,
                    entities,
                }
            }
            kind::PONG => Self::Pong { id: r.u32()? },
            kind::SERVER_BYE => Self::Bye {
                reason: r.text(MAX_TEXT)?,
            },
            other => return Err(DecodeError::Kind(other)),
        };
        r.end()?;
        Ok(message)
    }
}

/// Octets des capacités dans un `Snapshot`.
const ABILITIES_SIZE: usize = SLOTS * 5 + 2 + 4 * 4;
/// Octets d'un tir dans un `Snapshot`.
const SHOT_SIZE: usize = 4 + 1 + 4 + 36 + 7;

/// Entités qui tiennent dans un `Snapshot` avec `shots` tirs (les premières
/// de la liste), pour rester sous [`MAX_DATAGRAM`].
pub fn fitting(entities: &[EntitySnapshot], shots: usize) -> usize {
    // En-tête 5, tick 4, acquittement 4, état 37, arme 13, capacités, nombres
    // 1 et 2.
    let mut size =
        HEADER + 4 + 4 + 37 + 13 + ABILITIES_SIZE + 1 + shots.min(MAX_SHOTS) * SHOT_SIZE + 2;
    for (index, entity) in entities.iter().enumerate() {
        size += 4 + 1 + entity.hero.len().min(MAX_HERO) + 21;
        if size > MAX_DATAGRAM {
            return index;
        }
    }
    entities.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use promethee_sim::abilities::Slot;

    fn command(sequence: u32) -> Command {
        Command {
            sequence,
            forward: 1,
            right: -1,
            buttons: promethee_sim::JUMP,
            yaw: 0.5,
            pitch: -0.25,
            seen: 0,
        }
    }

    fn shot(number: u32, hit: Option<Hit>) -> Shot {
        Shot {
            number,
            kind: ShotKind::Blast,
            shooter: 1000,
            from: [0.0, 1.5, 0.0],
            to: [1.0, 2.0, 30.0],
            normal: [0.0, 1.0, 0.0],
            hit,
        }
    }

    #[test]
    fn client_messages_round_trip() {
        for message in [
            ClientMessage::Hello {
                name: "Joueur".into(),
                hero: "soldier-76".into(),
            },
            ClientMessage::Commands((1..=3).map(command).collect()),
            ClientMessage::Ping { id: 7 },
            ClientMessage::Bye,
        ] {
            let bytes = message.encode().unwrap();
            assert_eq!(&bytes[..4], b"PRM\x06");
            assert_eq!(ClientMessage::decode(&bytes), Ok(message));
        }
    }

    #[test]
    fn server_messages_round_trip() {
        let local = PlayerState {
            position: [1.0, 2.0, 3.0],
            velocity: [0.0, -1.0, 0.5],
            yaw: 1.0,
            pitch: 0.1,
            grounded: true,
            crouch: 0.4,
        };
        for message in [
            ServerMessage::Welcome {
                player: 1000,
                tick_us: 16_000,
                collision: 0xDEAD_BEEF_0123_4567,
                map: "practice-range".into(),
            },
            ServerMessage::Reject {
                reason: "serveur plein".into(),
            },
            ServerMessage::Snapshot {
                tick: 42,
                acknowledged: 9,
                local,
                weapon: WeaponState {
                    ammo: 12,
                    cooldown: 0.05,
                    reload: 0.0,
                    rockets: 3.5,
                },
                abilities: AbilityState {
                    slots: [
                        Slot {
                            charges: 2,
                            recharge: 1.5,
                        },
                        Slot::default(),
                    ],
                    held: 16,
                    rewind: 0.25,
                    visor: 1.75,
                    hurt: 12.5,
                    charge: 321.5,
                },
                shots: vec![
                    shot(1, None),
                    shot(
                        2,
                        Some(Hit {
                            target: 3,
                            damage: 40,
                            head: true,
                            killed: false,
                        }),
                    ),
                ],
                entities: vec![EntitySnapshot {
                    id: 1001,
                    hero: "mannequin".into(),
                    position: [4.0, 0.0, -2.0],
                    yaw: 3.0,
                    crouch: 0.2,
                    health: 150,
                    max_health: 200,
                }],
            },
            ServerMessage::Pong { id: 7 },
            ServerMessage::Bye {
                reason: "arrêt".into(),
            },
        ] {
            let bytes = message.encode().unwrap();
            assert_eq!(ServerMessage::decode(&bytes), Ok(message));
        }
    }

    #[test]
    fn foreign_or_broken_datagrams_are_refused() {
        assert_eq!(
            ClientMessage::decode(b"hello"),
            Err(DecodeError::NotPrometheus)
        );
        assert_eq!(
            ClientMessage::decode(b"PRM\x09\x01"),
            Err(DecodeError::Version(9))
        );
        assert_eq!(
            ServerMessage::decode(b"PRM\x06\x63"),
            Err(DecodeError::Kind(0x63))
        );
        let mut ping = ClientMessage::Ping { id: 1 }.encode().unwrap();
        ping.pop();
        assert!(matches!(
            ClientMessage::decode(&ping),
            Err(DecodeError::Malformed(_))
        ));
        ping.extend_from_slice(&[0, 0]);
        assert!(matches!(
            ClientMessage::decode(&ping),
            Err(DecodeError::Malformed(_))
        ));
        // Angle non fini dans une commande.
        let mut bad = ClientMessage::Commands(vec![command(1)]).encode().unwrap();
        let at = HEADER + 1 + 8;
        bad[at..at + 4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(ClientMessage::decode(&bad).is_err());
    }

    #[test]
    fn long_texts_are_cut_on_a_character_boundary() {
        let name = "é".repeat(40);
        let bytes = ClientMessage::Hello {
            name,
            hero: "x".into(),
        }
        .encode()
        .unwrap();
        let ClientMessage::Hello { name, .. } = ClientMessage::decode(&bytes).unwrap() else {
            panic!("Hello attendu");
        };
        assert_eq!(name, "é".repeat(16));
    }

    #[test]
    fn snapshots_stay_under_the_datagram_limit() {
        let entities: Vec<EntitySnapshot> = (0..200)
            .map(|id| EntitySnapshot {
                id,
                hero: "soldier-76".into(),
                position: [0.0; 3],
                yaw: 0.0,
                crouch: 0.0,
                health: 200,
                max_health: 200,
            })
            .collect();
        for shots in [0, MAX_SHOTS] {
            let fit = fitting(&entities, shots);
            assert!(fit > 17 && fit < 200, "{fit}");
            let snapshot = |count: usize| ServerMessage::Snapshot {
                tick: 0,
                acknowledged: 0,
                local: PlayerState::default(),
                weapon: WeaponState::default(),
                abilities: AbilityState::default(),
                shots: vec![shot(1, None); shots],
                entities: entities[..count].to_vec(),
            };
            assert!(snapshot(fit).encode().is_ok());
            assert!(snapshot(fit + 1).encode().is_err());
        }
        let full = ClientMessage::Commands((0..MAX_COMMANDS as u32).map(command).collect());
        assert!(full.encode().is_ok());
    }
}
