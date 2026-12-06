// SPDX-License-Identifier: MIT
//! Serveur de partie du bouchon : UDP chiffré, frames à 62,5 Hz.
//!
//! Le canal de messages des frames réutilise le code du client
//! (`client_net::orpheus::channel`, porté d'ORPHEUS) ; tout le reste (sièges,
//! fenêtres d'acquittement, renvois, minuterie) est écrit ici, côté serveur.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use client_net::game::{Appearance, EntityId, EntityState, PlayerState};
use client_net::orpheus::channel::{self, EncodedMessage, MAX_PER_KIND};
use client_net::orpheus::world::{self, SyntheticEntity, SyntheticLocal};
use orpheus_wire::bits::{BitReader, BitWriter};
use orpheus_wire::game_link::{
    ACK, FIN, KIND_CONTROL, KIND_FRAME, LinkCipher, MAX_DATAGRAM, Packet, ReceiveWindow, SYN,
    delivery, peek_connection,
};
use orpheus_wire::jam_codec::{Fields, Value};

use crate::{Seat, Shared, Step};

const LOAD_MAP: u32 = 20300;
const OWNERSHIP: u32 = 20302;
const PONG: u32 = 20306;
const MAP_LOADED: u32 = 21602;
const PING: u32 = 21610;
const SILENCE: Duration = Duration::from_secs(10);
const RESEND: Duration = Duration::from_millis(250);
/// Frames envoyées au plus d'un coup pour rattraper un retard.
const MAX_BURST: u32 = 8;

struct Outgoing {
    sequence: u32,
    message: EncodedMessage,
    packets: Vec<u32>,
    sent_at: Option<Instant>,
}

struct Peer {
    seat: Seat,
    address: SocketAddr,
    cipher: LinkCipher,
    window: ReceiveWindow,
    next_sequence: u32,
    open: bool,
    heard: Instant,
    frame: u32,
    outbox: Vec<Outgoing>,
    next_reliable_out: u32,
    next_reliable_in: u32,
    parked: BTreeMap<u32, channel::Message>,
    loaded: bool,
    /// Joueur simulé par le bouchon (autoritaire), piloté par les commandes.
    player: PlayerState,
    hero: String,
    last_command: Option<u32>,
}

/// Identifiant d'entité du joueur d'une connexion.
pub(crate) fn player_id(connection: u32) -> EntityId {
    PLAYER_IDS + connection
}

/// Les joueurs ont leurs identifiants à partir de là (les bots en dessous).
const PLAYER_IDS: EntityId = 1000;

impl Peer {
    fn packet(&mut self, kind: u8, flags: u8, payload: Vec<u8>) -> Option<(u32, Vec<u8>)> {
        let sequence = self.next_sequence;
        let packet = Packet {
            conn: self.seat.connection,
            kind,
            seq: sequence,
            ack: self.window.expected,
            ack_bits: self.window.bits,
            flags,
            payload,
        };
        let datagram = self.cipher.seal(&packet).ok()?;
        self.next_sequence = self.next_sequence.wrapping_add(1);
        Some((sequence, datagram))
    }

    fn queue(&mut self, shared: &Shared, id: u32, fields: &Fields) {
        if let Ok(message) = channel::encode(&shared.game_schemas, id, fields) {
            self.outbox.push(Outgoing {
                sequence: self.next_reliable_out,
                message,
                packets: Vec::new(),
                sent_at: None,
            });
            self.next_reliable_out += 1;
        }
    }

    /// Frame de monde : numéro, messages fiables dus, monde synthétique.
    fn frame(&mut self, shared: &Shared, players: &[SyntheticEntity]) -> Option<Vec<u8>> {
        let now = Instant::now();
        let due: Vec<usize> = self
            .outbox
            .iter()
            .enumerate()
            .filter(|(_, out)| out.sent_at.is_none_or(|at| now - at >= RESEND))
            .map(|(index, _)| index)
            .take(MAX_PER_KIND)
            .collect();
        let reliable: Vec<(u32, EncodedMessage)> = due
            .iter()
            .map(|&i| (self.outbox[i].sequence, self.outbox[i].message.clone()))
            .collect();
        let mut payload = BitWriter::new();
        payload.var_a(self.frame);
        channel::write_channel(&mut payload, &reliable, &[]).ok()?;
        payload.align();
        let mut entities = crate::bots(&shared.config, self.frame);
        entities.extend_from_slice(players);
        let local = SyntheticLocal {
            id: player_id(self.seat.connection),
            acknowledged: self.last_command.unwrap_or(0),
            state: self.player,
        };
        payload.raw(&world::encode(
            shared.config.tick,
            shared.collision_checksum,
            Some(&local),
            &entities,
        ));
        self.frame = self.frame.wrapping_add(1);
        let (sequence, datagram) = self.packet(KIND_FRAME, ACK, payload.into_bytes())?;
        for index in due {
            self.outbox[index].packets.push(sequence);
            self.outbox[index].sent_at = Some(now);
        }
        Some(datagram)
    }
}

fn clock_ns(epoch: Instant) -> u64 {
    u64::try_from(epoch.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

pub(crate) fn serve(socket: UdpSocket, shared: &Shared) {
    let epoch = Instant::now();
    let mut peers: HashMap<u32, Peer> = HashMap::new();
    let mut next_tick = Instant::now();
    let mut buffer = [0; MAX_DATAGRAM];
    while !shared.stop.load(Ordering::Relaxed) {
        match socket.recv_from(&mut buffer) {
            Ok((count, from)) => {
                receive(&socket, shared, &mut peers, &buffer[..count], from, epoch)
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(_) => {}
        }
        // Frames dues : on rattrape les ticks en retard (les minuteries de
        // Windows sont grossières, ~15 ms), au plus MAX_BURST d'un coup.
        let tick = shared.config.tick;
        let mut burst = 0;
        while Instant::now() >= next_tick && burst < MAX_BURST {
            next_tick += tick;
            burst += 1;
            // Tous les joueurs, vus par chacun (chacun reconnaît le sien).
            let players: Vec<SyntheticEntity> = peers
                .values()
                .filter(|peer| peer.open)
                .map(|peer| SyntheticEntity {
                    id: player_id(peer.seat.connection),
                    appearance: Appearance {
                        hero: peer.hero.clone(),
                        skin: None,
                    },
                    state: EntityState {
                        position: peer.player.position,
                        yaw: peer.player.yaw,
                    },
                })
                .collect();
            peers.retain(|&connection, peer| {
                if peer.heard.elapsed() > SILENCE {
                    shared.step(Step::GameClosed {
                        connection,
                        reason: "silence de plus de 10 s",
                    });
                    return false;
                }
                if peer.open
                    && let Some(datagram) = peer.frame(shared, &players)
                {
                    let _ = socket.send_to(&datagram, peer.address);
                }
                true
            });
        }
        if Instant::now() >= next_tick {
            next_tick = Instant::now() + tick; // trop en retard : on repart d'ici
        }
        // Attente des paquets jusqu'à la prochaine frame, pas au-delà.
        let wait = next_tick.saturating_duration_since(Instant::now());
        let _ = socket.set_read_timeout(Some(wait.max(Duration::from_millis(1))));
    }
}

fn receive(
    socket: &UdpSocket,
    shared: &Shared,
    peers: &mut HashMap<u32, Peer>,
    datagram: &[u8],
    from: SocketAddr,
    epoch: Instant,
) {
    let Some(connection) = peek_connection(datagram) else {
        return;
    };
    let peer = match peers.entry(connection) {
        Entry::Occupied(entry) => entry.into_mut(),
        Entry::Vacant(slot) => {
            // Premier paquet d'un siège attribué par le lobby : il doit être un SYN.
            let mut seats = shared.seats.lock().expect("verrou");
            let Some(index) = seats.iter().position(|s| s.connection == connection) else {
                return;
            };
            let seat = seats[index].clone();
            let cipher = LinkCipher::new(seat.key_in, seat.key_out);
            let Some(packet) = cipher.open(datagram) else {
                return;
            };
            if packet.flags & SYN == 0 {
                return;
            }
            seats.remove(index);
            let mut peer = Peer {
                seat,
                address: from,
                cipher,
                window: ReceiveWindow::default(),
                next_sequence: 0,
                open: false,
                heard: Instant::now(),
                frame: 0,
                outbox: Vec::new(),
                next_reliable_out: 0,
                next_reliable_in: 0,
                parked: BTreeMap::new(),
                loaded: false,
                player: spawn_point(&shared.config, connection),
                hero: shared.config.bot_hero.clone(),
                last_command: None,
            };
            peer.window.accept(packet.seq);
            if let Some((_, reply)) = peer.packet(KIND_CONTROL, SYN | ACK, Vec::new()) {
                let _ = socket.send_to(&reply, from);
            }
            slot.insert(peer);
            return;
        }
    };
    let Some(packet) = peer.cipher.open(datagram) else {
        return;
    };
    if !peer.window.accept(packet.seq) {
        return;
    }
    peer.heard = Instant::now();
    peer.address = from;
    peer.outbox.retain(|out| {
        !out.packets
            .iter()
            .any(|&sent| delivery(sent, packet.ack, packet.ack_bits) == Some(true))
    });
    if packet.flags & FIN != 0 {
        if let Some((_, reply)) = peer.packet(KIND_CONTROL, FIN | ACK, Vec::new()) {
            let _ = socket.send_to(&reply, from);
        }
        peers.remove(&connection);
        shared.step(Step::GameClosed {
            connection,
            reason: "FIN du client",
        });
        return;
    }
    if packet.flags & SYN != 0 {
        // SYN renvoyé (notre SYN|ACK s'est perdu) : on répond à nouveau.
        if let Some((_, reply)) = peer.packet(KIND_CONTROL, SYN | ACK, Vec::new()) {
            let _ = socket.send_to(&reply, from);
        }
        return;
    }
    if !peer.open {
        peer.open = true;
        let map = shared.config.map;
        peer.queue(
            shared,
            LOAD_MAP,
            &Fields::from([(0x4a8, Value::Unsigned(map))]),
        );
        shared.step(Step::GameOpened {
            connection,
            peer: from,
            name: peer.seat.name.clone(),
        });
    }
    if packet.kind != KIND_FRAME {
        return;
    }
    let mut bits = BitReader::new(&packet.payload);
    let Ok(channel) = channel::read_channel(&mut bits, &shared.game_schemas) else {
        return;
    };
    // Après le canal, aligné : les commandes du joueur (format PBC1).
    let start = bits.position().div_ceil(8).min(packet.payload.len());
    if let Some(block) = world::decode_commands(&packet.payload[start..]) {
        apply_commands(peer, shared, block);
    }
    for message in channel.reliable {
        if message.sequence >= peer.next_reliable_in {
            peer.parked.insert(message.sequence, message.message);
        }
    }
    let mut messages = Vec::new();
    while let Some(message) = peer.parked.remove(&peer.next_reliable_in) {
        peer.next_reliable_in += 1;
        messages.push(message);
    }
    messages.extend(channel.unreliable);
    for message in messages {
        match message.id {
            MAP_LOADED if !peer.loaded => {
                peer.loaded = true;
                peer.queue(shared, OWNERSHIP, &Fields::new());
                shared.step(Step::MapLoaded { connection });
            }
            PING => {
                // Comme ORPHEUS : horodatages du client, puis réception et envoi (ns).
                let mut stamps = match message.fields.get(&0x80) {
                    Some(Value::Array(stamps)) => stamps.clone(),
                    _ => Vec::new(),
                };
                let now = clock_ns(epoch);
                stamps.extend([Value::Unsigned(now), Value::Unsigned(now)]);
                let index = message
                    .fields
                    .get(&0x78)
                    .cloned()
                    .unwrap_or(Value::Unsigned(0));
                peer.queue(
                    shared,
                    PONG,
                    &Fields::from([(0x78, index), (0x80, Value::Array(stamps))]),
                );
            }
            _ => {}
        }
    }
}

/// Point d'apparition d'un joueur : devant l'origine, un peu décalé par
/// connexion, sur le sol de la carte (ou, s'il n'y en a pas là, sur celui
/// de l'origine, comme le client hors ligne).
fn spawn_point(config: &crate::Config, connection: u32) -> PlayerState {
    let offset = (connection % 8) as f32 - 3.5;
    match config.floor(offset, -5.0) {
        Some(y) => PlayerState::at([offset, y, -5.0]),
        None => PlayerState::at([0.0, config.floor(0.0, 0.0).unwrap_or(0.0), 0.0]),
    }
}

/// Applique, dans l'ordre et une seule fois, les commandes nouvelles.
fn apply_commands(peer: &mut Peer, shared: &Shared, block: world::CommandBlock) {
    if valid_hero(&block.hero) {
        peer.hero = block.hero;
    }
    let dt = shared.config.tick.as_secs_f32();
    for command in block.commands {
        if peer
            .last_command
            .is_some_and(|last| command.sequence <= last)
        {
            continue;
        }
        peer.player = promethee_sim::step_in(
            &peer.player,
            &command,
            dt,
            shared.config.collision.as_deref(),
        );
        peer.last_command = Some(command.sequence);
    }
}

/// Même règle que les noms de paquets : minuscules ASCII, chiffres, `_`, `-`.
fn valid_hero(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}
