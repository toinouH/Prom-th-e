// SPDX-License-Identifier: MIT
//! Serveur ORPHEUS « bouchon », cleanroom : juste assez du protocole 1.74
//! pour qu'un client fasse tout le parcours de connexion sans le jeu.
//!
//! - **Lobby** (TCP) : poignée de main, annonce des groupes, connexion par
//!   nom, demande de Practice Range, billet de passation. Le comportement
//!   suit celui d'ORPHEUS (`jam_handshake.rs`, `lobby_session.rs`,
//!   `match_handoff.rs`), réécrit ici ; les codecs viennent d'`orpheus-wire`.
//! - **Partie** (UDP) : ouverture SYN/ACK, frames à 62,5 Hz, chargement de
//!   map (20300) renvoyé jusqu'à acquittement, puis, à la confirmation du
//!   client (21602), le premier message d'entrée en jeu (20302) ; réponse aux
//!   pings (20306) ; coupure après 10 s de silence ; FIN.
//!
//! Les schémas des messages sont **synthétiques** ([`LOBBY_SCHEMAS`],
//! [`GAME_SCHEMAS`]) : écrits pour ce projet, ils ne viennent pas du jeu et ne
//! valent que face à ce bouchon. Aucune entité n'est simulée : le « monde »
//! des frames est un remplissage fixe.

mod game;
mod lobby;

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use orpheus_wire::jam_codec::Schemas;

/// Schémas synthétiques du lobby (même chemin que dans un runtime ORPHEUS).
pub const LOBBY_SCHEMAS: &str = include_str!("../runtime/data/schemas_174.json");
/// Schémas synthétiques de la partie.
pub const GAME_SCHEMAS: &str = include_str!("../runtime/data/game_schemas_174.json");

/// Map annoncée par défaut : un GUID de type map (0x08…) choisi pour le bouchon.
pub const DEFAULT_MAP: u64 = 0x0800_0000_0000_0001;
/// Pas d'une frame de partie (62,5 Hz).
pub const FRAME: Duration = Duration::from_millis(16);

#[derive(Clone, Debug)]
pub struct Config {
    /// Adresse d'écoute (lobby TCP et partie UDP).
    pub bind: IpAddr,
    pub lobby_port: u16,
    pub game_port: u16,
    /// Adresse du serveur de partie écrite dans le billet. `None` : l'adresse
    /// locale par laquelle le client a joint le lobby.
    pub public_host: Option<String>,
    pub map: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            lobby_port: 3724,
            game_port: 3730,
            public_host: None,
            map: DEFAULT_MAP,
        }
    }
}

/// Ce qui se passe côté serveur, pour le terminal et les tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    LobbyConnected {
        peer: SocketAddr,
    },
    LoggedIn {
        peer: SocketAddr,
        name: String,
    },
    PracticeRequested {
        peer: SocketAddr,
    },
    HandoffSent {
        connection: u32,
        host: String,
        port: u16,
    },
    GameOpened {
        connection: u32,
        peer: SocketAddr,
        name: String,
    },
    MapLoaded {
        connection: u32,
    },
    GameClosed {
        connection: u32,
        reason: &'static str,
    },
    LobbyClosed {
        peer: SocketAddr,
        reason: String,
    },
}

/// Siège attribué par le lobby, en attente de la connexion UDP.
#[derive(Clone, Debug)]
pub(crate) struct Seat {
    pub connection: u32,
    pub key_in: [u8; 32],
    pub key_out: [u8; 32],
    pub name: String,
}

pub(crate) struct Shared {
    pub lobby_schemas: Schemas,
    pub game_schemas: Schemas,
    pub config: Config,
    pub game_port: u16,
    pub seats: Mutex<Vec<Seat>>,
    pub steps: Sender<Step>,
    pub stop: AtomicBool,
    pub next_connection: Mutex<u32>,
}

impl Shared {
    pub fn step(&self, step: Step) {
        let _ = self.steps.send(step);
    }
}

/// Bouchon démarré ; s'arrête à `stop` ou à sa destruction.
pub struct Bouchon {
    pub lobby: SocketAddr,
    pub game: SocketAddr,
    pub steps: Receiver<Step>,
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl Bouchon {
    pub fn start(config: Config) -> io::Result<Self> {
        let parse = |json: &str| {
            Schemas::from_json(json)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))
        };
        let lobby_listener = TcpListener::bind((config.bind, config.lobby_port))?;
        let game_socket = UdpSocket::bind((config.bind, config.game_port))?;
        lobby_listener.set_nonblocking(true)?;
        game_socket.set_read_timeout(Some(Duration::from_millis(2)))?;
        let lobby = lobby_listener.local_addr()?;
        let game = game_socket.local_addr()?;
        let (steps_tx, steps) = mpsc::channel();
        let shared = Arc::new(Shared {
            lobby_schemas: parse(LOBBY_SCHEMAS)?,
            game_schemas: parse(GAME_SCHEMAS)?,
            game_port: game.port(),
            config,
            seats: Mutex::new(Vec::new()),
            steps: steps_tx,
            stop: AtomicBool::new(false),
            next_connection: Mutex::new(1),
        });
        let threads = vec![
            {
                let shared = shared.clone();
                thread::Builder::new()
                    .name("bouchon-lobby".into())
                    .spawn(move || lobby::serve(lobby_listener, &shared))?
            },
            {
                let shared = shared.clone();
                thread::Builder::new()
                    .name("bouchon-partie".into())
                    .spawn(move || game::serve(game_socket, &shared))?
            },
        ];
        Ok(Self {
            lobby,
            game,
            steps,
            shared,
            threads,
        })
    }

    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

impl Drop for Bouchon {
    fn drop(&mut self) {
        self.stop();
    }
}
