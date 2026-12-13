// SPDX-License-Identifier: MIT
//! Lobby du bouchon : TCP, poignée de main côté serveur, trames JAM.

use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use hmac::{Hmac, KeyInit, Mac};
use orpheus_wire::jam_cipher::Jam;
use orpheus_wire::jam_codec::{Fields, Value};
use orpheus_wire::jam_framing::{self, FrameReader};
use sha2::Sha256;

use crate::{Seat, Shared, Step};

/// Écriture sur une socket non bloquante : attend que le tampon d'envoi se
/// libère au lieu d'échouer, pour ne jamais couper une trame chiffrée en deux.
struct Patient<'a>(&'a TcpStream);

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

const HELLO_CLIENT: &[u8; 17] = b"HELLO PRO CLIENT\0";
const HELLO_SERVER: &[u8; 17] = b"HELLO PRO SERVER\0";

const IN_CONNECT: u32 = 0xf5ff_548a;
const OUT_CONNECT: u32 = 0x3c7e_3468;
const GAME_REQUEST: u32 = 0xa6e5_3896;
const HANDOFF: u32 = 0x074d_ad18;
const HELLO: u32 = 20500;
const DISCONNECT: u32 = 20503;
const LOGIN: u32 = 21800;
const CREATE_GAME: u32 = 24000;
const HANDOFF_MESSAGE: u32 = 20600;
/// Raison de refus « client incompatible » (même valeur qu'ORPHEUS).
const INCOMPATIBLE_CLIENT: u64 = 0x0de0_0000_0001_03bf;
const PING_INTERVAL: Duration = Duration::from_secs(10);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) fn serve(listener: TcpListener, shared: &Arc<Shared>) {
    while !shared.stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, peer)) => {
                let shared = shared.clone();
                let _ = thread::Builder::new()
                    .name(format!("bouchon-lobby-{peer}"))
                    .spawn(move || {
                        let reason = match session(stream, peer, &shared) {
                            Ok(()) => "fermé par le client".to_owned(),
                            Err(error) => error.to_string(),
                        };
                        shared.step(Step::LobbyClosed { peer, reason });
                    });
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    }
}

fn proof(first: &[u8], second: &[u8]) -> [u8; 32] {
    let mut mac = Hmac::<Sha256>::new_from_slice(&[0; 32]).expect("HMAC accepte toute clé");
    mac.update(first);
    mac.update(second);
    mac.finalize().into_bytes().into()
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(bytes)
}

/// Côté serveur de la poignée de main. Renvoie (serveur → client, client → serveur).
fn handshake(stream: &mut TcpStream, connection: u32) -> io::Result<(Jam, Jam)> {
    let mut hello = [0; 17];
    stream.read_exact(&mut hello)?;
    if &hello != HELLO_CLIENT {
        return Err(invalid("salut du client inattendu"));
    }
    stream.write_all(HELLO_SERVER)?;
    let mut message = [0; 40];
    stream.read_exact(&mut message)?;
    let client_nonce: [u8; 32] = message[8..].try_into().expect("32 octets");
    let mut challenge: [u8; 65] = random()?;
    challenge[32] = 0; // difficulté nulle : pas de preuve de travail
    stream.write_all(&challenge)?;
    let server_nonce = &challenge[33..];
    stream.read_exact(&mut message)?;
    let client_proof = proof(&client_nonce, server_nonce);
    if message[8..] != client_proof {
        return Err(invalid("preuve du client invalide"));
    }
    let server_proof = proof(server_nonce, &client_nonce);

    // Bloc d'état : signé par ORPHEUS avec sa clé ; le bouchon n'a pas de
    // secret et ne signe rien. Seule la séquence (256..260) est lue par le client.
    let mut blob = [0u8; 292];
    blob[256..260].copy_from_slice(&connection.to_le_bytes());
    let mut outgoing = Jam::new(&client_proof);
    outgoing.crypt_in_place(&mut blob);
    stream.write_all(&server_proof)?;
    stream.write_all(&blob)?;
    Ok((outgoing, Jam::new(&server_proof)))
}

struct Connection<'a> {
    stream: TcpStream,
    outgoing: Jam,
    groups: Vec<u32>,
    shared: &'a Shared,
}

impl Connection<'_> {
    fn send(&mut self, crc: u32, id: u32, fields: &Fields) -> io::Result<bool> {
        // On n'envoie que dans un groupe annoncé par le client (comme ORPHEUS).
        let Some(index) = self.groups.iter().position(|&group| group == crc) else {
            return Ok(false);
        };
        let schemas = &self.shared.lobby_schemas;
        let mut frame = schemas
            .header(crc, index as u8 + 1, id)
            .map_err(|e| invalid(&e.to_string()))?;
        frame.extend(
            schemas
                .encode(crc, id, fields)
                .map_err(|e| invalid(&e.to_string()))?,
        );
        jam_framing::send_frame(&mut Patient(&self.stream), &mut self.outgoing, &frame)?;
        Ok(true)
    }

    fn control(&mut self, payload: &[u8]) -> io::Result<()> {
        jam_framing::send_frame(&mut Patient(&self.stream), &mut self.outgoing, payload)
    }
}

fn session(mut stream: TcpStream, peer: SocketAddr, shared: &Shared) -> io::Result<()> {
    // Sous Windows et macOS, la connexion acceptée hérite du mode non bloquant
    // de la socket d'écoute ; la session utilise des lectures bloquantes avec délai.
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    let connection = {
        let mut next = shared.next_connection.lock().expect("verrou");
        let connection = *next;
        *next = next.wrapping_add(1).max(1) & 0x0fff_ffff;
        connection
    };
    let (outgoing, incoming) = handshake(&mut stream, connection)?;
    shared.step(Step::LobbyConnected { peer });
    // Lectures non bloquantes avec une courte pause : sous Windows, un délai de
    // lecture qui expire laisse la socket TCP dans un état indéterminé.
    stream.set_read_timeout(None)?;
    stream.set_nonblocking(true)?;
    let local = stream.local_addr()?.ip();
    let mut reader = FrameReader::new(incoming);
    let mut lobby = Connection {
        stream: stream.try_clone()?,
        outgoing,
        groups: Vec::new(),
        shared,
    };
    let mut name = String::new();
    let mut last_ping = Instant::now();
    let mut data = [0; 16_384];

    while !shared.stop.load(Ordering::Relaxed) {
        if last_ping.elapsed() >= PING_INTERVAL {
            lobby.control(&[jam_framing::CONTROL_WIRE, jam_framing::PING])?;
            last_ping = Instant::now();
        }
        let count = match stream.read(&mut data) {
            Ok(0) => return Ok(()),
            Ok(count) => count,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                thread::sleep(Duration::from_millis(10));
                continue;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        for frame in reader.feed(&data[..count]) {
            let [wire, offset, ..] = frame.as_slice() else {
                continue;
            };
            if *wire == jam_framing::CONTROL_WIRE {
                match *offset {
                    jam_framing::ANNOUNCE => {
                        lobby.groups = jam_framing::parse_announcement(&frame)?;
                        lobby.control(&jam_framing::CONNECTED)?;
                    }
                    jam_framing::PING => lobby.control(&jam_framing::PONG)?,
                    _ => {}
                }
                continue;
            }
            let Some(&crc) = lobby.groups.get(usize::from(*wire) - 1) else {
                continue;
            };
            let schemas = &shared.lobby_schemas;
            let Ok((id, body)) = schemas.split(crc, &frame) else {
                continue;
            };
            let Ok(fields) = schemas.decode(crc, id, body, false) else {
                continue;
            };
            match (crc, id) {
                (OUT_CONNECT, LOGIN) => {
                    name = match fields.get(&0x78) {
                        Some(Value::String(name)) if !name.trim().is_empty() => {
                            name.trim().to_owned()
                        }
                        // Compte local par défaut, seulement depuis la même machine.
                        _ if peer.ip().is_loopback() => "Joueur".to_owned(),
                        _ => {
                            lobby.send(
                                IN_CONNECT,
                                DISCONNECT,
                                &Fields::from([
                                    (0x78, Value::Unsigned(INCOMPATIBLE_CLIENT)),
                                    (0x80, Value::Bool(false)),
                                ]),
                            )?;
                            return Err(invalid("connexion distante sans nom refusée"));
                        }
                    };
                    let tag = format!("{name}#{}", 1000 + connection % 9000);
                    lobby.send(
                        IN_CONNECT,
                        HELLO,
                        &Fields::from([(0xa8, Value::String(tag))]),
                    )?;
                    shared.step(Step::LoggedIn {
                        peer,
                        name: name.clone(),
                    });
                }
                (GAME_REQUEST, CREATE_GAME) => {
                    let practice = matches!(fields.get(&0x78), Some(Value::Unsigned(2)))
                        && matches!(fields.get(&0xa8), Some(Value::Unsigned(4)));
                    if !practice || name.is_empty() {
                        continue;
                    }
                    shared.step(Step::PracticeRequested { peer });
                    handoff(&mut lobby, shared, connection, &name, local)?;
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn bytes(values: &[u8]) -> Value {
    Value::Array(
        values
            .iter()
            .map(|&b| Value::Unsigned(u64::from(b)))
            .collect(),
    )
}

fn handoff(
    lobby: &mut Connection<'_>,
    shared: &Shared,
    connection: u32,
    name: &str,
    local: IpAddr,
) -> io::Result<()> {
    let seat = Seat {
        connection,
        key_in: random()?,
        key_out: random()?,
        name: name.to_owned(),
    };
    let host = match &shared.config.public_host {
        Some(host) => host.clone(),
        None => local.to_string(),
    };
    let mut address = [0u8; 64];
    let length = host.len().min(63);
    address[..length].copy_from_slice(&host.as_bytes()[..length]);
    let ticket = Fields::from([
        (
            0,
            Value::Struct(Fields::from([
                (0, Value::Unsigned(u64::from(connection))),
                (8, Value::Unsigned(0xb0c0)),
            ])),
        ),
        (0x28, Value::Unsigned(u64::from(connection))),
        (0x2c, Value::Unsigned(u64::from(shared.game_port))),
        (0x2e, bytes(&address)),
        (0x6e, bytes(&address)),
        // Côté serveur : 0xae = clé entrante, 0xce = clé sortante.
        (0xae, bytes(&seat.key_in)),
        (0xce, bytes(&seat.key_out)),
        (0xee, Value::Bool(false)),
    ]);
    shared.seats.lock().expect("verrou").push(seat);
    lobby.send(
        HANDOFF,
        HANDOFF_MESSAGE,
        &Fields::from([(0x78, Value::Bool(false)), (0x80, Value::Struct(ticket))]),
    )?;
    shared.step(Step::HandoffSent {
        connection,
        host,
        port: shared.game_port,
    });
    Ok(())
}
