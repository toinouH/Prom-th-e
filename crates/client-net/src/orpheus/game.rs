// SPDX-License-Identifier: MIT
//! Lien de partie : UDP chiffré (AES-256-GCM) avec le serveur ORPHEUS.
//!
//! Ouverture : SYN → SYN|ACK → ACK, avec l'identifiant de connexion et les
//! clés du billet de passation. Ensuite :
//!
//! - **serveur → client** : des frames de monde (`KIND_FRAME`) qui commencent
//!   par un numéro (var_a) et un canal de messages JAM ([`super::channel`]) ;
//!   le reste (réplication, StateScript) va à un [`WorldSink`]
//!   ([`super::world::WorldDecoder`]). Les messages fiables sont remis dans l'ordre de
//!   leur séquence, une seule fois.
//! - **client → serveur** : un canal de messages, sans numéro de frame ni
//!   commandes de déplacement pour l'instant. Les messages fiables sont
//!   renvoyés tant que l'en-tête d'un paquet du serveur ne les a pas acquittés.
//!
//! Comme le vrai client (cf. `game_ingress.rs` d'ORPHEUS) : à la réception du
//! chargement de map (20300), on répond « map chargée » (21602), ce qui
//! déclenche l'entrée en jeu côté serveur ; et on envoie un ping (21610) par
//! seconde, auquel le serveur répond (20306) avec ses horodatages.
//!
//! Le serveur coupe un client silencieux depuis 10 s : on renvoie un paquet
//! à chaque frame reçue et au moins toutes les [`KEEPALIVE`].

use std::collections::BTreeMap;
use std::io;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use orpheus_wire::bits::{BitReader, BitWriter};
use orpheus_wire::game_link::{
    ACK, FIN, KIND_CONTROL, KIND_FRAME, LinkCipher, MAX_DATAGRAM, Packet, ReceiveWindow, SYN,
    delivery,
};
use orpheus_wire::jam_codec::{Fields, Schemas, Value};

use promethee_proto::udp::receive_within;

use super::channel::{self, Channel, EncodedMessage, MAX_PER_KIND, Message};
use super::lobby::Handoff;

/// Attente maximale d'un paquet du serveur.
const RECEIVE_WAIT: Duration = Duration::from_millis(20);
/// Intervalle maximum entre deux paquets envoyés.
pub const KEEPALIVE: Duration = Duration::from_secs(1);
/// Délai avant de renvoyer un message fiable non acquitté.
pub const RESEND: Duration = Duration::from_millis(250);

/// Messages à envoyer ou à renvoyer, d'après l'heure de leur dernier envoi :
/// leurs places dans la file, pas plus que n'en tient une frame.
pub fn due(sent: impl Iterator<Item = Option<Instant>>, now: Instant) -> Vec<usize> {
    sent.enumerate()
        .filter(|(_, sent)| sent.is_none_or(|at| now - at >= RESEND))
        .map(|(index, _)| index)
        .take(MAX_PER_KIND)
        .collect()
}
/// Intervalle des pings.
pub const PING_INTERVAL: Duration = Duration::from_secs(1);
/// Durée maximale de lecture par appel à [`GameLink::poll`].
pub const POLL_BUDGET: Duration = Duration::from_millis(10);
/// Délai d'ouverture du lien.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Chargement de map (ClientInInstance), champ 0x4a8 = GUID de la map.
pub const LOAD_MAP: u32 = 20300;
pub const LOAD_MAP_FIELD: u32 = 0x4a8;
/// Réponse au ping, avec nos horodatages suivis de ceux du serveur.
pub const PONG: u32 = 20306;
/// Map chargée (ClientOutInstance).
pub const MAP_LOADED: u32 = 21602;
/// Ping (ClientOutInstance) : 0x78 = numéro, 0x80 = horodatages (ns).
pub const PING: u32 = 21610;
const PING_INDEX: u32 = 0x78;
const PING_STAMPS: u32 = 0x80;

/// Reçoit la partie d'une frame qui suit le canal de messages : réplication
/// des entités et StateScript. Pas encore décodée.
pub trait WorldSink: Send {
    /// `frame` : numéro de frame ; `data` : toute la frame ; `bit` : position du monde.
    fn world(&mut self, frame: u32, data: &[u8], bit: usize);
}

/// Ce qu'une frame reçue a apporté, messages fiables remis dans l'ordre.
#[derive(Debug, Default, PartialEq)]
pub struct FrameEvents {
    pub frame: u32,
    pub messages: Vec<Message>,
    /// GUID de map si la frame contenait un chargement (20300).
    pub load_map: Option<u64>,
}

#[derive(Debug, thiserror::Error)]
pub enum GameError {
    #[error("lien de partie : {0}")]
    Io(#[from] io::Error),
    #[error("pas de réponse du serveur de partie en {0:?}")]
    Timeout(Duration),
    #[error("chiffrement du paquet impossible")]
    Seal,
    #[error("frame de partie illisible : {0}")]
    Frame(String),
    #[error("message de partie impossible à encoder : {0}")]
    Encode(String),
    #[error("le serveur a fermé le lien de partie")]
    Closed,
}

/// Message fiable en attente d'acquittement.
struct Outgoing {
    sequence: u32,
    id: u32,
    message: EncodedMessage,
    /// Paquets qui l'ont porté (un renvoi en ajoute un).
    packets: Vec<u32>,
    sent_at: Option<Instant>,
}

pub struct GameLink {
    socket: UdpSocket,
    cipher: LinkCipher,
    connection: u32,
    next_sequence: u32,
    window: ReceiveWindow,
    schemas: Arc<Schemas>,
    last_sent: Instant,
    outbox: Vec<Outgoing>,
    next_reliable_out: u32,
    next_reliable_in: u32,
    parked: BTreeMap<u32, Message>,
    pings: bool,
    ping_index: u32,
    last_ping: Option<Instant>,
    epoch: Instant,
    map_loaded_sent: bool,
    pub server: SocketAddr,
    /// Dernier aller-retour mesuré par ping.
    pub rtt: Option<Duration>,
}

impl GameLink {
    /// Ouvre le lien décrit par le billet de passation. `fallback_host` sert si
    /// l'adresse du billet est vide (serveur local).
    pub fn connect(
        handoff: &Handoff,
        fallback_host: &str,
        schemas: Arc<Schemas>,
    ) -> Result<Self, GameError> {
        let host = if handoff.host.is_empty() {
            fallback_host
        } else {
            &handoff.host
        };
        let server = (host, handoff.port)
            .to_socket_addrs()?
            .find(SocketAddr::is_ipv4)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "aucune adresse IPv4"))?;
        let socket = UdpSocket::bind(("0.0.0.0", 0))?;
        socket.connect(server)?;
        socket.set_nonblocking(true)?;
        let mut link = Self {
            socket,
            cipher: LinkCipher::new(handoff.key_in, handoff.key_out),
            connection: handoff.connection,
            next_sequence: 0,
            window: ReceiveWindow::default(),
            schemas,
            last_sent: Instant::now(),
            outbox: Vec::new(),
            next_reliable_out: 0,
            next_reliable_in: 0,
            parked: BTreeMap::new(),
            pings: true,
            ping_index: 0,
            last_ping: None,
            epoch: Instant::now(),
            map_loaded_sent: false,
            server,
            rtt: None,
        };
        link.open()?;
        Ok(link)
    }

    fn send_packet(&mut self, kind: u8, flags: u8, payload: Vec<u8>) -> Result<u32, GameError> {
        let sequence = self.next_sequence;
        let packet = Packet {
            conn: self.connection,
            kind,
            seq: sequence,
            ack: self.window.expected,
            ack_bits: self.window.bits,
            flags,
            payload,
        };
        let datagram = self.cipher.seal(&packet).map_err(|_| GameError::Seal)?;
        match self.socket.send(&datagram) {
            // Tampon d'envoi plein : paquet perdu, comme en route.
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            sent => {
                sent?;
            }
        }
        self.next_sequence = self.next_sequence.wrapping_add(1);
        self.last_sent = Instant::now();
        Ok(sequence)
    }

    /// Prochain paquet authentifié, ou `None` après un court délai.
    fn receive(&mut self) -> Result<Option<Packet>, GameError> {
        let mut buffer = [0; MAX_DATAGRAM];
        loop {
            let received = receive_within(&self.socket, &mut buffer, RECEIVE_WAIT)?;
            let Some((count, _)) = received else {
                return Ok(None);
            };
            // Paquet non authentifié, d'une autre connexion ou rejoué : ignoré.
            let Some(packet) = self.cipher.open(&buffer[..count]) else {
                continue;
            };
            if packet.conn == self.connection && self.window.accept(packet.seq) {
                self.acknowledged(packet.ack, packet.ack_bits);
                return Ok(Some(packet));
            }
        }
    }

    /// Retire les messages fiables dont un paquet porteur est acquitté.
    fn acknowledged(&mut self, ack: u32, ack_bits: u64) {
        self.outbox.retain(|outgoing| {
            !outgoing
                .packets
                .iter()
                .any(|&packet| delivery(packet, ack, ack_bits) == Some(true))
        });
    }

    fn open(&mut self) -> Result<(), GameError> {
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        let mut retry = Instant::now();
        self.send_packet(KIND_CONTROL, SYN, Vec::new())?;
        loop {
            if Instant::now() >= deadline {
                return Err(GameError::Timeout(CONNECT_TIMEOUT));
            }
            match self.receive()? {
                Some(packet) if packet.flags & (SYN | ACK) == SYN | ACK => {
                    self.send_packet(KIND_CONTROL, ACK, Vec::new())?;
                    return Ok(());
                }
                Some(_) => {}
                None if retry.elapsed() > Duration::from_secs(1) => {
                    // SYN perdu : on le renvoie (nouvelle séquence, la fenêtre l'exige).
                    self.send_packet(KIND_CONTROL, SYN, Vec::new())?;
                    retry = Instant::now();
                }
                None => {}
            }
        }
    }

    /// Met un message fiable en file ; il partira avec le prochain paquet.
    pub fn send_reliable(&mut self, id: u32, fields: &Fields) -> Result<u32, GameError> {
        let message = channel::encode(&self.schemas, id, fields)
            .map_err(|error| GameError::Encode(error.to_string()))?;
        let sequence = self.next_reliable_out;
        self.next_reliable_out += 1;
        self.outbox.push(Outgoing {
            sequence,
            id,
            message,
            packets: Vec::new(),
            sent_at: None,
        });
        Ok(sequence)
    }

    /// Messages fiables pas encore acquittés (identifiants).
    pub fn unacknowledged(&self) -> Vec<u32> {
        self.outbox.iter().map(|outgoing| outgoing.id).collect()
    }

    fn ping_message(&mut self) -> Option<EncodedMessage> {
        if !self.pings
            || self
                .last_ping
                .is_some_and(|at| at.elapsed() < PING_INTERVAL)
        {
            return None;
        }
        self.last_ping = Some(Instant::now());
        self.ping_index = self.ping_index.wrapping_add(1);
        let fields = Fields::from([
            (PING_INDEX, Value::Unsigned(u64::from(self.ping_index))),
            (
                PING_STAMPS,
                Value::Array(vec![Value::Unsigned(self.clock_ns())]),
            ),
        ]);
        match channel::encode(&self.schemas, PING, &fields) {
            Ok(message) => Some(message),
            Err(_) => {
                // Schémas sans ping : on s'en passe.
                self.pings = false;
                None
            }
        }
    }

    fn clock_ns(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    /// Envoie les messages dus (fiables nouveaux ou à renvoyer, ping) et
    /// `tail` (octets après le canal, alignés : commandes face au bouchon), ou
    /// un simple ACK si `acknowledge` et rien d'autre à dire.
    fn flush(&mut self, acknowledge: bool, tail: Option<&[u8]>) -> Result<(), GameError> {
        let now = Instant::now();
        let due = due(self.outbox.iter().map(|outgoing| outgoing.sent_at), now);
        let ping = self.ping_message();
        if due.is_empty() && ping.is_none() && tail.is_none() {
            if acknowledge || self.last_sent.elapsed() >= KEEPALIVE {
                self.send_packet(KIND_CONTROL, ACK, Vec::new())?;
            }
            return Ok(());
        }
        let reliable: Vec<(u32, EncodedMessage)> = due
            .iter()
            .map(|&index| {
                let outgoing = &self.outbox[index];
                (outgoing.sequence, outgoing.message.clone())
            })
            .collect();
        let unreliable: Vec<EncodedMessage> = ping.into_iter().collect();
        let mut payload = BitWriter::new();
        channel::write_channel(&mut payload, &reliable, &unreliable)
            .map_err(|error| GameError::Encode(error.to_string()))?;
        if let Some(tail) = tail {
            payload.align();
            payload.raw(tail);
        }
        let packet = self.send_packet(KIND_FRAME, ACK, payload.into_bytes())?;
        for index in due {
            let outgoing = &mut self.outbox[index];
            outgoing.packets.push(packet);
            outgoing.sent_at = Some(now);
        }
        Ok(())
    }

    /// Traite ce qui est arrivé (attend au plus un court délai) et entretient le lien.
    pub fn poll(
        &mut self,
        world: &mut dyn WorldSink,
        tail: Option<&[u8]>,
    ) -> Result<Vec<FrameEvents>, GameError> {
        let mut frames = Vec::new();
        let mut acknowledge = false;
        // Le serveur envoie en continu (62,5 Hz) : on ne lit que pendant une
        // tranche de temps, sinon on ne répondrait jamais.
        let until = Instant::now() + POLL_BUDGET;
        while let Some(packet) = self.receive()? {
            acknowledge = true;
            if packet.flags & FIN != 0 {
                return Err(GameError::Closed);
            }
            if packet.kind == KIND_FRAME {
                let events = self.read_frame(&packet.payload, world)?;
                frames.push(events);
            }
            if Instant::now() >= until {
                break;
            }
        }
        self.flush(acknowledge, tail)?;
        Ok(frames)
    }

    fn read_frame(
        &mut self,
        payload: &[u8],
        world: &mut dyn WorldSink,
    ) -> Result<FrameEvents, GameError> {
        let mut bits = BitReader::new(payload);
        let frame = bits.var_a().map_err(|e| GameError::Frame(e.to_string()))?;
        let Channel {
            reliable,
            unreliable,
        } = channel::read_channel(&mut bits, &self.schemas)
            .map_err(|e| GameError::Frame(e.to_string()))?;
        world.world(frame, payload, bits.position());

        // Fiables : une seule fois, dans l'ordre des séquences.
        for message in reliable {
            if message.sequence >= self.next_reliable_in {
                self.parked.insert(message.sequence, message.message);
            }
        }
        let mut messages = Vec::new();
        while let Some(message) = self.parked.remove(&self.next_reliable_in) {
            self.next_reliable_in += 1;
            messages.push(message);
        }
        messages.extend(unreliable);

        let mut load_map = None;
        for message in &messages {
            match message.id {
                LOAD_MAP => {
                    if let Some(Value::Unsigned(map)) = message.fields.get(&LOAD_MAP_FIELD) {
                        load_map = Some(*map);
                    }
                    // Pas encore de map à charger côté client : on confirme tout de suite.
                    if !self.map_loaded_sent {
                        self.map_loaded_sent = true;
                        self.send_reliable(MAP_LOADED, &Fields::new())?;
                    }
                }
                PONG => {
                    if let Some(Value::Array(stamps)) = message.fields.get(&PING_STAMPS)
                        && let Some(Value::Unsigned(sent)) = stamps.first()
                    {
                        let now = self.clock_ns();
                        if *sent <= now {
                            self.rtt = Some(Duration::from_nanos(now - sent));
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(FrameEvents {
            frame,
            messages,
            load_map,
        })
    }

    /// Ferme proprement le lien (FIN).
    pub fn close(mut self) {
        let _ = self.send_packet(KIND_CONTROL, FIN | ACK, Vec::new());
    }
}
