// SPDX-License-Identifier: MIT
//! Lien de partie : UDP chiffré (AES-256-GCM) avec le serveur ORPHEUS.
//!
//! Ouverture : SYN → SYN|ACK → ACK, avec l'identifiant de connexion et les
//! clés du billet de passation. Ensuite le serveur envoie des frames de monde
//! (`KIND_FRAME`). Chaque frame commence par un numéro (var_a) et un canal de
//! messages JAM ([`super::channel`]) ; le reste (réplication, StateScript) est
//! confié à un [`WorldSink`], pour l'instant un bouchon.
//!
//! Le serveur coupe un client silencieux depuis 10 s : on renvoie un ACK à
//! chaque frame reçue et au moins toutes les [`KEEPALIVE`].

use std::io;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use orpheus_wire::bits::BitReader;
use orpheus_wire::game_link::{
    ACK, FIN, KIND_CONTROL, KIND_FRAME, LinkCipher, MAX_DATAGRAM, Packet, ReceiveWindow, SYN,
};
use orpheus_wire::jam_codec::{Schemas, Value};

use super::channel::{self, Channel, Message};
use super::lobby::Handoff;

/// Intervalle maximum entre deux paquets envoyés.
pub const KEEPALIVE: Duration = Duration::from_secs(1);
/// Délai d'ouverture du lien.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Message de chargement de map (ClientInInstance).
pub const LOAD_MAP: u32 = 20300;
/// Champ de 20300 qui porte la map (GUID).
pub const LOAD_MAP_FIELD: u32 = 0x4a8;

/// Reçoit la partie d'une frame qui suit le canal de messages : réplication
/// des entités et StateScript. Pas encore décodée.
pub trait WorldSink: Send {
    /// `frame` : numéro de frame ; `rest` : données à partir de `bit` (en bits).
    fn world(&mut self, frame: u32, rest: &[u8], bit: usize);
}

/// Bouchon : compte les frames et les octets ignorés.
#[derive(Debug, Default)]
pub struct IgnoredWorld {
    pub frames: u64,
    pub bytes: u64,
}

impl WorldSink for IgnoredWorld {
    fn world(&mut self, _frame: u32, rest: &[u8], bit: usize) {
        self.frames += 1;
        self.bytes += (rest.len() - (bit / 8).min(rest.len())) as u64;
    }
}

/// Ce qu'une frame reçue a apporté.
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
    #[error("le serveur a fermé le lien de partie")]
    Closed,
}

pub struct GameLink {
    socket: UdpSocket,
    cipher: LinkCipher,
    connection: u32,
    next_sequence: u32,
    window: ReceiveWindow,
    schemas: Arc<Schemas>,
    last_sent: Instant,
    pub server: SocketAddr,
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
        socket.set_read_timeout(Some(Duration::from_millis(200)))?;
        let mut link = Self {
            socket,
            cipher: LinkCipher::new(handoff.key_in, handoff.key_out),
            connection: handoff.connection,
            next_sequence: 0,
            window: ReceiveWindow::default(),
            schemas,
            last_sent: Instant::now(),
            server,
        };
        link.open()?;
        Ok(link)
    }

    fn send(&mut self, kind: u8, flags: u8, payload: Vec<u8>) -> Result<(), GameError> {
        let packet = Packet {
            conn: self.connection,
            kind,
            seq: self.next_sequence,
            ack: self.window.expected,
            ack_bits: self.window.bits,
            flags,
            payload,
        };
        let datagram = self.cipher.seal(&packet).map_err(|_| GameError::Seal)?;
        self.socket.send(&datagram)?;
        self.next_sequence = self.next_sequence.wrapping_add(1);
        self.last_sent = Instant::now();
        Ok(())
    }

    /// Prochain paquet authentifié, ou `None` après un court délai.
    fn receive(&mut self) -> Result<Option<Packet>, GameError> {
        let mut buffer = [0; MAX_DATAGRAM];
        loop {
            match self.socket.recv(&mut buffer) {
                Ok(count) => {
                    // Paquet non authentifié, d'une autre connexion ou rejoué : ignoré.
                    let Some(packet) = self.cipher.open(&buffer[..count]) else {
                        continue;
                    };
                    if packet.conn != self.connection || !self.window.accept(packet.seq) {
                        continue;
                    }
                    return Ok(Some(packet));
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(None);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn open(&mut self) -> Result<(), GameError> {
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        let mut retry = Instant::now();
        self.send(KIND_CONTROL, SYN, Vec::new())?;
        loop {
            if Instant::now() >= deadline {
                return Err(GameError::Timeout(CONNECT_TIMEOUT));
            }
            match self.receive()? {
                Some(packet) if packet.flags & (SYN | ACK) == SYN | ACK => {
                    return self.send(KIND_CONTROL, ACK, Vec::new());
                }
                Some(_) => {}
                None if retry.elapsed() > Duration::from_secs(1) => {
                    // SYN perdu : on le renvoie (nouvelle séquence, la fenêtre l'exige).
                    self.send(KIND_CONTROL, SYN, Vec::new())?;
                    retry = Instant::now();
                }
                None => {}
            }
        }
    }

    /// Traite ce qui est arrivé (attend au plus un court délai) et entretient le lien.
    pub fn poll(&mut self, world: &mut dyn WorldSink) -> Result<Vec<FrameEvents>, GameError> {
        let mut frames = Vec::new();
        let mut acknowledge = false;
        while let Some(packet) = self.receive()? {
            acknowledge = true;
            if packet.flags & FIN != 0 {
                return Err(GameError::Closed);
            }
            if packet.kind == KIND_FRAME {
                frames.push(self.read_frame(&packet.payload, world)?);
            }
        }
        if acknowledge || self.last_sent.elapsed() >= KEEPALIVE {
            self.send(KIND_CONTROL, ACK, Vec::new())?;
        }
        Ok(frames)
    }

    fn read_frame(
        &self,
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
        let messages: Vec<Message> = reliable
            .into_iter()
            .map(|reliable| reliable.message)
            .chain(unreliable)
            .collect();
        let load_map = messages
            .iter()
            .filter(|message| message.id == LOAD_MAP)
            .find_map(|message| match message.fields.get(&LOAD_MAP_FIELD) {
                Some(Value::Unsigned(map)) => Some(*map),
                _ => None,
            });
        Ok(FrameEvents {
            frame,
            messages,
            load_map,
        })
    }

    /// Ferme proprement le lien (FIN).
    pub fn close(mut self) {
        let _ = self.send(KIND_CONTROL, FIN | ACK, Vec::new());
    }
}
