// SPDX-License-Identifier: MIT
//! Session complète contre un faux serveur ORPHEUS, en local, sans données du jeu.
//!
//! Le faux serveur suit le code d'ORPHEUS (`jam_handshake.rs`,
//! `lobby_session.rs`, `match_handoff.rs`, `game_connection.rs`) avec des
//! schémas synthétiques réduits aux messages échangés : poignée de main,
//! annonce, PING, connexion, demande de Practice Range, billet, ouverture du
//! lien UDP, frame de chargement de map, ACK de maintien et FIN.

#![cfg(not(target_arch = "wasm32"))]

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use client_net::orpheus::game::{LOAD_MAP, LOAD_MAP_FIELD};
use client_net::orpheus::handshake::{HELLO_CLIENT, HELLO_SERVER};
use client_net::orpheus::lobby::{
    CREATE_GAME, GAME_REQUEST, GROUPS, HANDOFF, HANDOFF_MESSAGE, HELLO, IN_CONNECT, LOGIN,
    OUT_CONNECT,
};
use client_net::orpheus::orpheus_wire::bits::BitWriter;
use client_net::orpheus::orpheus_wire::game_link::{
    ACK, FIN, KIND_CONTROL, KIND_FRAME, LinkCipher, MAX_DATAGRAM, Packet, SYN,
};
use client_net::orpheus::orpheus_wire::jam_cipher::Jam;
use client_net::orpheus::orpheus_wire::jam_codec::{Fields, Schemas, Value};
use client_net::orpheus::orpheus_wire::jam_framing::{self, FrameReader};
use client_net::orpheus::session::{self, NetEvent, SessionConfig};
use hmac::{Hmac, Mac};
use sha2::Sha256;

const PRACTICE_RANGE: u64 = 0x0800_0000_0000_0465;
const CONNECTION: u32 = 77;
const SERVER_IN: [u8; 32] = [0x11; 32];
const SERVER_OUT: [u8; 32] = [0x22; 32];

const LOBBY_SCHEMAS: &str = r#"{
  "F5FF548A": {
    "20500": [{"type":12,"off":168,"count":0,"array":false}],
    "20503": [{"type":8,"off":120,"count":0,"array":false},
              {"type":0,"off":128,"count":0,"array":false}]
  },
  "3C7E3468": {"21800": [{"type":12,"off":120,"count":0,"array":false}]},
  "A6E53896": {"24000": [{"type":8,"off":120,"count":0,"array":false},
                         {"type":12,"off":128,"count":0,"array":false},
                         {"type":8,"off":168,"count":0,"array":false}]},
  "074DAD18": {"20600": [
    {"type":0,"off":120,"count":0,"array":false},
    {"type":14,"off":128,"count":0,"array":false,"fields":[
      {"type":14,"off":0,"count":0,"array":false,"fields":[
        {"type":8,"off":0,"count":0,"array":false},
        {"type":8,"off":8,"count":0,"array":false}]},
      {"type":6,"off":40,"count":0,"array":false},
      {"type":4,"off":44,"count":0,"array":false},
      {"type":1,"off":46,"count":64,"array":false},
      {"type":1,"off":110,"count":64,"array":false},
      {"type":1,"off":174,"count":32,"array":false},
      {"type":1,"off":206,"count":32,"array":false},
      {"type":0,"off":238,"count":0,"array":false}]}
  ]}
}"#;

const GAME_SCHEMAS: &str = r#"{
  "C77F6403": {"20300": [{"type":8,"off":1192,"count":0,"array":false}]}
}"#;

fn proof(first: &[u8], second: &[u8]) -> [u8; 32] {
    let mut mac = Hmac::<Sha256>::new_from_slice(&[0; 32]).unwrap();
    mac.update(first);
    mac.update(second);
    mac.finalize().into_bytes().into()
}

fn bytes(values: &[u8]) -> Value {
    Value::Array(
        values
            .iter()
            .map(|&b| Value::Unsigned(u64::from(b)))
            .collect(),
    )
}

/// Côté serveur de la poignée de main (cf. `jam_handshake::handshake_io`).
fn server_handshake(stream: &mut TcpStream) -> (Jam, Jam) {
    let mut hello = [0; 17];
    stream.read_exact(&mut hello).unwrap();
    assert_eq!(&hello, HELLO_CLIENT);
    stream.write_all(HELLO_SERVER).unwrap();
    let mut message = [0; 40];
    stream.read_exact(&mut message).unwrap();
    assert_eq!(message[..8], [0; 8], "préfixe nul du nonce client");
    let client_nonce: [u8; 32] = message[8..].try_into().unwrap();
    let mut challenge = [0x5a; 65];
    challenge[32] = 0;
    stream.write_all(&challenge).unwrap();
    let server_nonce = &challenge[33..];
    stream.read_exact(&mut message).unwrap();
    let client_proof = proof(&client_nonce, server_nonce);
    assert_eq!(message[8..], client_proof, "preuve du client");
    let server_proof = proof(server_nonce, &client_nonce);
    let mut tx = Jam::new(&client_proof);
    let mut blob = [7u8; 292];
    blob[256..260].copy_from_slice(&0xdead_beefu32.to_le_bytes());
    tx.crypt_in_place(&mut blob);
    stream.write_all(&server_proof).unwrap();
    stream.write_all(&blob).unwrap();
    (tx, Jam::new(&server_proof))
}

struct Frames {
    stream: TcpStream,
    reader: FrameReader,
    pending: Vec<Vec<u8>>,
}

impl Frames {
    fn next(&mut self) -> Vec<u8> {
        while self.pending.is_empty() {
            let mut data = [0; 4096];
            let count = self.stream.read(&mut data).unwrap();
            assert!(count > 0, "le client a fermé le lobby");
            self.pending = self.reader.feed(&data[..count]);
            self.pending.reverse();
        }
        self.pending.pop().unwrap()
    }
}

fn wire_of(crc: u32) -> u8 {
    GROUPS.iter().position(|&g| g == crc).unwrap() as u8 + 1
}

fn fake_server(lobby: TcpListener, game: UdpSocket, log: mpsc::Sender<&'static str>) {
    let schemas = Schemas::from_json(LOBBY_SCHEMAS).unwrap();
    let game_schemas = Schemas::from_json(GAME_SCHEMAS).unwrap();
    let (mut stream, _) = lobby.accept().unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let (mut tx, rx) = server_handshake(&mut stream);
    let mut frames = Frames {
        stream: stream.try_clone().unwrap(),
        reader: FrameReader::new(rx),
        pending: Vec::new(),
    };
    log.send("poignée de main").unwrap();

    // Annonce des groupes du client, CONNECTED, puis un PING de contrôle.
    let announcement = frames.next();
    assert_eq!(
        announcement[..2],
        [jam_framing::CONTROL_WIRE, jam_framing::ANNOUNCE]
    );
    assert_eq!(
        jam_framing::parse_announcement(&announcement).unwrap(),
        GROUPS
    );
    jam_framing::send_frame(&mut stream, &mut tx, &jam_framing::CONNECTED).unwrap();
    jam_framing::send_frame(
        &mut stream,
        &mut tx,
        &[jam_framing::CONTROL_WIRE, jam_framing::PING],
    )
    .unwrap();

    let mut send = |stream: &mut TcpStream, crc: u32, id: u32, fields: Fields| {
        let mut frame = schemas.header(crc, wire_of(crc), id).unwrap();
        frame.extend(schemas.encode(crc, id, &fields).unwrap());
        jam_framing::send_frame(stream, &mut tx, &frame).unwrap();
    };
    let decode = |frame: Vec<u8>, crc: u32| {
        assert_eq!(frame[0], wire_of(crc), "groupe sur le fil");
        let (id, body) = schemas.split(crc, &frame).unwrap();
        (id, schemas.decode(crc, id, body, true).unwrap())
    };

    // Le client envoie sa connexion sans attendre CONNECTED ; il répond au
    // PING en lisant la suite, donc avant sa demande de partie.
    let (id, login) = decode(frames.next(), OUT_CONNECT);
    assert_eq!(id, LOGIN);
    assert_eq!(login[&0x78], Value::String("Joueur".into()));
    log.send("connexion").unwrap();
    send(
        &mut stream,
        IN_CONNECT,
        HELLO,
        Fields::from([(0xa8, Value::String("Joueur#1234".into()))]),
    );

    assert_eq!(frames.next(), jam_framing::PONG, "réponse au PING");
    let (id, request) = decode(frames.next(), GAME_REQUEST);
    assert_eq!(id, CREATE_GAME);
    assert_eq!(
        request[&0x78],
        Value::Unsigned(2),
        "Practice Range : type 2"
    );
    assert_eq!(
        request[&0xa8],
        Value::Unsigned(4),
        "Practice Range : drapeaux 4"
    );
    log.send("practice").unwrap();

    let mut address = [0u8; 64];
    address[..9].copy_from_slice(b"127.0.0.1");
    let ticket = Fields::from([
        (
            0,
            Value::Struct(Fields::from([
                (0, Value::Unsigned(5)),
                (8, Value::Unsigned(6)),
            ])),
        ),
        (0x28, Value::Unsigned(u64::from(CONNECTION))),
        (
            0x2c,
            Value::Unsigned(u64::from(game.local_addr().unwrap().port())),
        ),
        (0x2e, bytes(&address)),
        (0x6e, bytes(&address)),
        (0xae, bytes(&SERVER_IN)),
        (0xce, bytes(&SERVER_OUT)),
        (0xee, Value::Bool(false)),
    ]);
    send(
        &mut stream,
        HANDOFF,
        HANDOFF_MESSAGE,
        Fields::from([(0x78, Value::Bool(false)), (0x80, Value::Struct(ticket))]),
    );

    // Lien UDP : SYN, SYN|ACK, ACK, frame de chargement, ACK, FIN.
    let cipher = LinkCipher::new(SERVER_IN, SERVER_OUT);
    game.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut buffer = [0; MAX_DATAGRAM];
    let mut receive = || {
        let (count, from) = game.recv_from(&mut buffer).unwrap();
        (
            cipher.open(&buffer[..count]).expect("paquet authentifié"),
            from,
        )
    };
    let (syn, client) = receive();
    assert_eq!(
        (syn.conn, syn.flags, syn.kind),
        (CONNECTION, SYN, KIND_CONTROL)
    );
    let mut reply = Packet {
        conn: CONNECTION,
        flags: SYN | ACK,
        ack: syn.seq + 1,
        ..Packet::default()
    };
    game.send_to(&cipher.seal(&reply).unwrap(), client).unwrap();
    let (ack, _) = receive();
    assert_eq!(ack.flags, ACK);
    assert_eq!(ack.ack, 1, "le client accuse réception du SYN|ACK");
    log.send("lien udp").unwrap();

    let mut message = BitWriter::new();
    message.raw(&[0, 0]); // protocole ClientInInstance, message 20300
    let (body, bits) = game_schemas
        .encode_bits(
            0xc77f_6403,
            LOAD_MAP,
            &Fields::from([(LOAD_MAP_FIELD, Value::Unsigned(PRACTICE_RANGE))]),
        )
        .unwrap();
    message.raw_bits(&body, bits).unwrap();
    let mut frame = BitWriter::new();
    frame.var_a(42);
    frame.bit(true);
    frame.bits(1, 4).unwrap();
    frame.bits(0, 4).unwrap();
    frame.align();
    frame.raw(&0u32.to_le_bytes());
    frame
        .raw_bits(message.as_bytes(), message.bit_len())
        .unwrap();
    frame.raw(b"monde non decode");
    reply.seq = 1;
    reply.kind = KIND_FRAME;
    reply.flags = ACK;
    reply.payload = frame.into_bytes();
    game.send_to(&cipher.seal(&reply).unwrap(), client).unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut acknowledged = false;
    loop {
        assert!(Instant::now() < deadline, "pas de FIN du client");
        let (packet, _) = receive();
        if packet.ack >= 2 {
            acknowledged = true;
        }
        if packet.flags & FIN != 0 {
            break;
        }
    }
    assert!(acknowledged, "la frame n'a jamais été acquittée");
    log.send("fin").unwrap();
}

#[test]
fn connects_to_practice_range_and_receives_the_map() {
    let runtime = std::env::temp_dir().join(format!("promethee-runtime-{}", std::process::id()));
    std::fs::create_dir_all(runtime.join("data")).unwrap();
    std::fs::write(runtime.join(session::LOBBY_SCHEMAS), LOBBY_SCHEMAS).unwrap();
    std::fs::write(runtime.join(session::GAME_SCHEMAS), GAME_SCHEMAS).unwrap();

    let lobby = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let game = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = lobby.local_addr().unwrap();
    let (log, steps) = mpsc::channel();
    let server = thread::spawn(move || fake_server(lobby, game, log));

    let mut handle = session::spawn(SessionConfig {
        lobby: address.to_string(),
        name: "Joueur".into(),
        runtime: PathBuf::from(&runtime),
    });
    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !events.iter().any(|e| matches!(e, NetEvent::LoadMap { .. })) {
        assert!(Instant::now() < deadline, "événements reçus : {events:?}");
        match handle.events.recv_timeout(Duration::from_millis(100)) {
            Ok(NetEvent::Ended { error }) => {
                panic!("session terminée : {error:?} après {events:?}")
            }
            Ok(event) => events.push(event),
            Err(_) => {}
        }
    }
    handle.stop();
    server.join().expect("faux serveur");

    assert_eq!(
        events,
        [
            NetEvent::Connecting {
                lobby: address.to_string()
            },
            NetEvent::LobbyConnected,
            NetEvent::LoggedIn {
                battle_tag: Some("Joueur#1234".into())
            },
            NetEvent::PracticeRequested,
            NetEvent::Handoff {
                host: "127.0.0.1".into(),
                port: events
                    .iter()
                    .find_map(|e| match e {
                        NetEvent::Handoff { port, .. } => Some(*port),
                        _ => None,
                    })
                    .unwrap(),
            },
            NetEvent::GameLinked,
            NetEvent::LoadMap {
                map: PRACTICE_RANGE
            },
        ]
    );
    assert_eq!(
        steps.try_iter().collect::<Vec<_>>(),
        [
            "poignée de main",
            "connexion",
            "practice",
            "lien udp",
            "fin"
        ]
    );
    assert!(matches!(
        handle.events.try_iter().last(),
        Some(NetEvent::Ended { error: None })
    ));
    let _ = std::fs::remove_dir_all(runtime);
}

#[test]
fn missing_runtime_is_reported() {
    let mut handle = session::spawn(SessionConfig {
        lobby: "127.0.0.1:1".into(),
        name: String::new(),
        runtime: PathBuf::from("/nulle/part"),
    });
    let event = handle.events.recv_timeout(Duration::from_secs(5)).unwrap();
    let NetEvent::Ended { error: Some(error) } = event else {
        panic!("attendu une erreur, reçu {event:?}");
    };
    assert!(error.contains("schemas_174.json"), "{error}");
    handle.stop();
}
