// SPDX-License-Identifier: MIT
//! Connexion au lobby ORPHEUS : TCP, poignée de main, trames JAM chiffrées.
//!
//! Le client annonce les groupes de protocole qu'il comprend ; leur position
//! dans l'annonce (à partir de 1) sert d'indice sur le fil dans les deux sens,
//! et le serveur ne nous envoie que les messages de ces groupes.
//!
//! Déroulé (calqué sur le test de bout en bout d'ORPHEUS,
//! `rust/src/lobby_session.rs`) : annonce → connexion (21800) → accueil
//! (20500) → demande de Practice Range (24000) → passation de partie (20600).

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

use orpheus_wire::jam_cipher::Jam;
use orpheus_wire::jam_codec::{Fields, Schemas, Value};
use orpheus_wire::jam_framing::{self, FrameReader};

use super::handshake::{self, Channel};

/// Écriture sur une socket non bloquante : attend que le tampon d'envoi se
/// libère au lieu d'échouer, pour ne jamais couper une trame chiffrée en deux.
pub struct Patient<'a>(pub &'a TcpStream);

impl Write for Patient<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        loop {
            match (&mut &*self.0).write(data) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                other => return other,
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Messages du lobby reçus par le client.
pub const IN_CONNECT: u32 = 0xf5ff_548a;
/// Messages du lobby envoyés par le client.
pub const OUT_CONNECT: u32 = 0x3c7e_3468;
pub const GAME_REQUEST: u32 = 0xa6e5_3896;
pub const HANDOFF: u32 = 0x074d_ad18;
pub const ENDORSEMENTS: u32 = 0x79bf_ddbe;
pub const PROGRESSION: u32 = 0x779a_8581;
pub const HERO_CATALOG: u32 = 0x70e5_a247;

pub const LOGIN: u32 = 21800;
pub const HELLO: u32 = 20500;
pub const DISCONNECT: u32 = 20503;
pub const CREATE_GAME: u32 = 24000;
pub const HANDOFF_MESSAGE: u32 = 20600;

/// Groupes annoncés, dans l'ordre (indice sur le fil = position + 1). Même
/// ensemble que le client de référence des tests d'ORPHEUS.
pub const GROUPS: [u32; 7] = [
    IN_CONNECT,
    OUT_CONNECT,
    GAME_REQUEST,
    ENDORSEMENTS,
    PROGRESSION,
    HERO_CATALOG,
    HANDOFF,
];

/// Délai maximum de chaque étape du lobby.
pub const STEP_TIMEOUT: Duration = Duration::from_secs(30);
/// Pause entre deux lectures vides quand on attend une réponse.
const WAIT_SLICE: Duration = Duration::from_millis(5);

/// Message décodé : groupe, identifiant, champs.
pub type LobbyMessage = (u32, u32, Fields);

/// Billet de passation : où et comment rejoindre la partie en UDP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handoff {
    pub match_id: [u64; 2],
    pub connection: u32,
    pub host: String,
    pub port: u16,
    /// Clé du sens serveur → client.
    pub key_in: [u8; 32],
    /// Clé du sens client → serveur.
    pub key_out: [u8; 32],
}

#[derive(Debug, thiserror::Error)]
pub enum LobbyError {
    #[error("connexion au lobby : {0}")]
    Io(#[from] io::Error),
    #[error("message du lobby : {0}")]
    Codec(#[from] orpheus_wire::jam_codec::CodecError),
    #[error("le lobby a fermé la connexion")]
    Closed,
    #[error("pas de réponse du lobby en {0:?} ({1})")]
    Timeout(Duration, &'static str),
    #[error("le lobby a refusé la connexion (raison 0x{0:016X})")]
    Rejected(u64),
    #[error("billet de passation invalide : {0}")]
    BadHandoff(&'static str),
}

/// Connexion établie au lobby.
pub struct Lobby {
    stream: TcpStream,
    reader: FrameReader,
    outgoing: Jam,
    schemas: Arc<Schemas>,
    pending: Vec<Vec<u8>>,
    pub sequence: u32,
    pub address: SocketAddr,
}

impl Lobby {
    /// Ouvre la connexion TCP, fait la poignée de main et annonce les groupes.
    pub fn connect(address: impl ToSocketAddrs, schemas: Arc<Schemas>) -> Result<Self, LobbyError> {
        let address = address
            .to_socket_addrs()?
            .find(SocketAddr::is_ipv4)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "aucune adresse IPv4"))?;
        let mut stream = TcpStream::connect_timeout(&address, STEP_TIMEOUT)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(STEP_TIMEOUT))?;
        let channel = handshake::client_handshake(&mut stream)?;
        Self::from_channel(stream, channel, schemas)
    }

    fn from_channel(
        stream: TcpStream,
        channel: Channel,
        schemas: Arc<Schemas>,
    ) -> Result<Self, LobbyError> {
        // Ensuite, lectures non bloquantes : sous Windows, un délai de lecture
        // (SO_RCVTIMEO) qui expire laisse la socket TCP dans un état indéterminé
        // (erreur 997 observée), en plus d'être arrondi vers le haut.
        stream.set_read_timeout(None)?;
        stream.set_nonblocking(true)?;
        let address = stream.peer_addr()?;
        let sequence = channel.sequence();
        let mut lobby = Self {
            stream,
            reader: FrameReader::new(channel.incoming),
            outgoing: channel.outgoing,
            schemas,
            pending: Vec::new(),
            sequence,
            address,
        };
        let mut announcement = vec![jam_framing::CONTROL_WIRE, jam_framing::ANNOUNCE];
        announcement.extend_from_slice(&(GROUPS.len() as u32).to_le_bytes());
        for group in GROUPS {
            announcement.extend_from_slice(&group.to_le_bytes());
        }
        lobby.send_raw(&announcement)?;
        Ok(lobby)
    }

    fn send_raw(&mut self, payload: &[u8]) -> io::Result<()> {
        jam_framing::send_frame(&mut Patient(&self.stream), &mut self.outgoing, payload)
    }

    /// Envoie un message d'un groupe annoncé.
    pub fn send(&mut self, crc: u32, id: u32, fields: &Fields) -> Result<(), LobbyError> {
        let wire = GROUPS
            .iter()
            .position(|&group| group == crc)
            .map(|index| index as u8 + 1)
            .ok_or(LobbyError::BadHandoff("groupe non annoncé"))?;
        let mut frame = self.schemas.header(crc, wire, id)?;
        frame.extend(self.schemas.encode(crc, id, fields)?);
        self.send_raw(&frame)?;
        Ok(())
    }

    /// Se connecte sous `name` (identifiant de type tournoi, sans Battle.net).
    /// Vide : compte local par défaut, accepté seulement depuis la même machine.
    pub fn login(&mut self, name: &str) -> Result<Fields, LobbyError> {
        let fields = if name.trim().is_empty() {
            Fields::new()
        } else {
            Fields::from([(0x78, Value::String(name.trim().to_owned()))])
        };
        self.send(OUT_CONNECT, LOGIN, &fields)?;
        let (_, _, hello) = self.wait_for(|crc, id| (crc, id) == (IN_CONNECT, HELLO), "accueil")?;
        Ok(hello)
    }

    /// Demande une Practice Range en solo et attend le billet de passation.
    pub fn request_practice(&mut self) -> Result<Handoff, LobbyError> {
        let request = Fields::from([
            (0x78, Value::Unsigned(2)),
            (0x80, Value::String(String::new())),
            (0xa8, Value::Unsigned(4)),
        ]);
        self.send(GAME_REQUEST, CREATE_GAME, &request)?;
        let (_, _, fields) = self.wait_for(
            |crc, id| (crc, id) == (HANDOFF, HANDOFF_MESSAGE),
            "passation de partie",
        )?;
        parse_handoff(&fields)
    }

    /// Attend un message précis ; les autres sont ignorés, une déconnexion
    /// annoncée devient une erreur.
    pub fn wait_for(
        &mut self,
        wanted: impl Fn(u32, u32) -> bool,
        step: &'static str,
    ) -> Result<LobbyMessage, LobbyError> {
        let deadline = Instant::now() + STEP_TIMEOUT;
        loop {
            if Instant::now() >= deadline {
                return Err(LobbyError::Timeout(STEP_TIMEOUT, step));
            }
            let Some(message) = self.next_message()? else {
                std::thread::sleep(WAIT_SLICE);
                continue;
            };
            let (crc, id, fields) = &message;
            if (*crc, *id) == (IN_CONNECT, DISCONNECT) {
                let reason = match fields.get(&0x78) {
                    Some(Value::Unsigned(reason)) => *reason,
                    _ => 0,
                };
                return Err(LobbyError::Rejected(reason));
            }
            if wanted(*crc, *id) {
                return Ok(message);
            }
        }
    }

    /// Prochain message décodé, ou `None` tout de suite si rien n'est arrivé.
    /// Répond aux PING de contrôle au passage.
    pub fn next_message(&mut self) -> Result<Option<LobbyMessage>, LobbyError> {
        loop {
            if self.pending.is_empty() {
                let mut data = [0; 16_384];
                match self.stream.read(&mut data) {
                    Ok(0) => return Err(LobbyError::Closed),
                    Ok(count) => self.pending = self.reader.feed(&data[..count]),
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
                self.pending.reverse();
            }
            while let Some(frame) = self.pending.pop() {
                if let Some(message) = self.handle_frame(&frame)? {
                    return Ok(Some(message));
                }
            }
        }
    }

    fn handle_frame(&mut self, frame: &[u8]) -> Result<Option<LobbyMessage>, LobbyError> {
        let [wire, offset, ..] = frame else {
            return Ok(None);
        };
        if *wire == jam_framing::CONTROL_WIRE {
            if *offset == jam_framing::PING {
                self.send_raw(&jam_framing::PONG)?;
            }
            // CONNECTED, PONG : rien à faire.
            return Ok(None);
        }
        let Some(&crc) = GROUPS.get(usize::from(*wire) - 1) else {
            return Ok(None);
        };
        // Un message que nos schémas ne décrivent pas est ignoré, pas fatal :
        // le serveur peut en envoyer que ce client ne traite pas encore.
        let Ok((id, body)) = self.schemas.split(crc, frame) else {
            return Ok(None);
        };
        match self.schemas.decode(crc, id, body, false) {
            Ok(fields) => Ok(Some((crc, id, fields))),
            Err(_) => Ok(None),
        }
    }

    /// Garde la connexion ouverte : à appeler régulièrement une fois en partie.
    pub fn keepalive(&mut self) -> Result<(), LobbyError> {
        while self.next_message()?.is_some() {}
        Ok(())
    }
}

/// Lit le billet de 20600 (voir `match_handoff.rs` d'ORPHEUS).
pub fn parse_handoff(fields: &Fields) -> Result<Handoff, LobbyError> {
    let Some(Value::Struct(ticket)) = fields.get(&0x80) else {
        return Err(LobbyError::BadHandoff("billet absent"));
    };
    let unsigned = |offset: u32, what: &'static str| match ticket.get(&offset) {
        Some(Value::Unsigned(value)) => Ok(*value),
        _ => Err(LobbyError::BadHandoff(what)),
    };
    let bytes = |offset: u32, what: &'static str| -> Result<Vec<u8>, LobbyError> {
        let Some(Value::Array(values)) = ticket.get(&offset) else {
            return Err(LobbyError::BadHandoff(what));
        };
        values
            .iter()
            .map(|value| match value {
                Value::Unsigned(byte) => {
                    u8::try_from(*byte).map_err(|_| LobbyError::BadHandoff(what))
                }
                _ => Err(LobbyError::BadHandoff(what)),
            })
            .collect()
    };
    let key = |offset, what| -> Result<[u8; 32], LobbyError> {
        bytes(offset, what)?
            .try_into()
            .map_err(|_| LobbyError::BadHandoff(what))
    };
    let address = bytes(0x2e, "adresse du serveur de partie")?;
    let length = address
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(address.len());
    let host = std::str::from_utf8(&address[..length])
        .map_err(|_| LobbyError::BadHandoff("adresse non ASCII"))?
        .to_owned();
    let match_id = match ticket.get(&0) {
        Some(Value::Struct(id)) => {
            let part = |offset| match id.get(&offset) {
                Some(Value::Unsigned(value)) => *value,
                _ => 0,
            };
            [part(0), part(8)]
        }
        _ => [0, 0],
    };
    Ok(Handoff {
        match_id,
        connection: u32::try_from(unsigned(0x28, "identifiant de connexion")?)
            .map_err(|_| LobbyError::BadHandoff("identifiant de connexion"))?,
        host,
        port: u16::try_from(unsigned(0x2c, "port")?).map_err(|_| LobbyError::BadHandoff("port"))?,
        // Côté serveur, 0xae est la clé entrante et 0xce la sortante.
        key_in: key(0xce, "clé serveur → client")?,
        key_out: key(0xae, "clé client → serveur")?,
    })
}
