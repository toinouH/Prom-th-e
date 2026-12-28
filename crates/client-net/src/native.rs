// SPDX-License-Identifier: MIT
//! Protocole natif de Prométhée (`promethee-proto`) : adaptateur du client
//! pour `promethee-server`.
//!
//! Un seul socket UDP : `Hello` renvoyé jusqu'au `Welcome`, puis les
//! commandes du joueur (renvoyées jusqu'à leur acquittement) et un ping par
//! seconde ; chaque `Snapshot` reçu devient des [`GameEvent`] du modèle
//! interne. Le jeu ne voit rien du protocole.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use promethee_proto::udp::receive_within;
use promethee_proto::{
    ClientMessage, DEFAULT_PORT, EntityId, EntitySnapshot, MAX_COMMANDS, MAX_DATAGRAM,
    ServerMessage,
};

use crate::game::{
    AbilityState, Appearance, Command, EntityState, GameEvent, PlayerState, Shot, WeaponState,
};
use crate::session::{NetEvent, SessionHandle};

/// Réglages d'une session native.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeConfig {
    /// Adresse du serveur, `hôte` ou `hôte:port` (port par défaut 7777).
    pub server: String,
    /// Nom du joueur.
    pub name: String,
    /// Héros joué (nom de paquet).
    pub hero: String,
}

/// `Hello` renvoyé à ce rythme tant que le serveur n'a pas répondu.
const HELLO_EVERY: Duration = Duration::from_millis(250);
/// Abandon si le serveur ne répond pas.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Renvoi des commandes non acquittées.
const COMMAND_RESEND: Duration = Duration::from_millis(50);
/// Commandes gardées au plus en attente d'acquittement.
const MAX_UNACKNOWLEDGED: usize = 1024;
const PING_EVERY: Duration = Duration::from_secs(1);
/// Serveur muet plus longtemps : session terminée.
const SILENCE: Duration = Duration::from_secs(10);

/// Lance la session sur son propre thread.
pub fn spawn(config: NativeConfig) -> SessionHandle {
    crate::session::spawn(move |events, commands, stop| run(&config, events, commands, stop))
}

/// Adresse du serveur, port par défaut ajouté.
pub fn resolve(server: &str) -> Result<SocketAddr, String> {
    let with_port = if server.parse::<SocketAddr>().is_ok()
        || server.rsplit_once(':').is_some_and(|(host, port)| {
            !host.is_empty() && !host.ends_with(':') && port.parse::<u16>().is_ok()
        }) {
        server.to_owned()
    } else {
        format!("{server}:{DEFAULT_PORT}")
    };
    with_port
        .to_socket_addrs()
        .map_err(|e| format!("{with_port} : {e}"))?
        .next()
        .ok_or_else(|| format!("{with_port} : adresse introuvable"))
}

struct Link {
    socket: UdpSocket,
    buffer: Vec<u8>,
}

impl Link {
    fn send(&self, message: &ClientMessage) -> Result<(), String> {
        let bytes = message.encode().map_err(|e| e.to_string())?;
        match self.socket.send(&bytes) {
            Ok(_) => Ok(()),
            // Windows : le port n'était pas encore ouvert en face ; on renverra.
            // Tampon d'envoi plein : datagramme perdu, comme en route.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::ConnectionReset | io::ErrorKind::WouldBlock
                ) =>
            {
                Ok(())
            }
            Err(e) => Err(e.to_string()),
        }
    }

    /// Prochain message du serveur, en attendant au plus `wait`.
    fn receive(&mut self, wait: Duration) -> Result<Option<ServerMessage>, String> {
        match receive_within(&self.socket, &mut self.buffer, wait) {
            Ok(Some((size, _))) => Ok(ServerMessage::decode(&self.buffer[..size]).ok()),
            Ok(None) => Ok(None),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionRefused
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(e.to_string()),
        }
    }
}

/// Transforme les `Snapshot` en événements du modèle interne.
#[derive(Default)]
pub struct SnapshotDecoder {
    player: EntityId,
    last_tick: Option<u32>,
    appearances: BTreeMap<EntityId, String>,
    health: BTreeMap<EntityId, (u16, u16)>,
    /// Numéro du dernier tir transmis.
    last_shot: Option<u32>,
}

impl SnapshotDecoder {
    pub fn new(player: EntityId) -> Self {
        Self {
            player,
            ..Self::default()
        }
    }

    /// Événements d'un `Snapshot` ; rien s'il est plus ancien que le dernier
    /// reçu (datagrammes dans le désordre).
    pub fn decode(
        &mut self,
        tick: u32,
        acknowledged: u32,
        (local, weapon, abilities): (PlayerState, WeaponState, AbilityState),
        shots: Vec<Shot>,
        entities: Vec<EntitySnapshot>,
    ) -> Vec<GameEvent> {
        if self
            .last_tick
            .is_some_and(|last| tick.wrapping_sub(last) as i32 <= 0)
        {
            return Vec::new();
        }
        self.last_tick = Some(tick);
        let mut events = vec![GameEvent::LocalPlayer {
            id: self.player,
            acknowledged,
            state: local,
            gear: Some((weapon, abilities)),
        }];
        let mut present = BTreeSet::new();
        for entity in entities {
            present.insert(entity.id);
            if self.appearances.get(&entity.id) != Some(&entity.hero) {
                self.appearances.insert(entity.id, entity.hero.clone());
                events.push(GameEvent::EntitySpawned {
                    id: entity.id,
                    appearance: Appearance {
                        hero: entity.hero,
                        skin: None,
                    },
                });
            }
            events.push(GameEvent::EntityMoved {
                id: entity.id,
                tick,
                state: EntityState {
                    position: entity.position,
                    yaw: entity.yaw,
                    crouch: entity.crouch,
                },
            });
            let health = (entity.health, entity.max_health);
            if entity.max_health > 0 && self.health.insert(entity.id, health) != Some(health) {
                events.push(GameEvent::EntityHealth {
                    id: entity.id,
                    health: entity.health,
                    max: entity.max_health,
                });
            }
        }
        let gone: Vec<EntityId> = self
            .appearances
            .keys()
            .filter(|id| !present.contains(id))
            .copied()
            .collect();
        for id in gone {
            self.appearances.remove(&id);
            self.health.remove(&id);
            events.push(GameEvent::EntityDespawned { id });
        }
        for shot in shots {
            let fresh = self
                .last_shot
                .is_none_or(|last| shot.number.wrapping_sub(last) as i32 > 0);
            if fresh {
                self.last_shot = Some(shot.number);
                events.push(GameEvent::Shot(shot));
            }
        }
        events
    }
}

fn run(
    config: &NativeConfig,
    events: &Sender<NetEvent>,
    command_inbox: &Receiver<Command>,
    stop: &AtomicBool,
) -> Result<(), String> {
    let emit = |event| {
        let _ = events.send(event);
    };
    let address = resolve(&config.server)?;
    emit(NetEvent::Connecting {
        lobby: address.to_string(),
    });
    let local: SocketAddr = if address.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    }
    .parse()
    .expect("adresse locale");
    let socket = UdpSocket::bind(local).map_err(|e| e.to_string())?;
    socket.connect(address).map_err(|e| e.to_string())?;
    socket.set_nonblocking(true).map_err(|e| e.to_string())?;
    let mut link = Link {
        socket,
        buffer: vec![0; MAX_DATAGRAM + 1],
    };
    let hello = ClientMessage::Hello {
        name: config.name.clone(),
        hero: config.hero.clone(),
    };

    // Entrée en partie.
    let started = Instant::now();
    let mut hello_sent: Option<Instant> = None;
    let player = loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if started.elapsed() > CONNECT_TIMEOUT {
            return Err(format!(
                "pas de réponse de {address} (serveur Prométhée lancé ? port UDP ouvert ?)"
            ));
        }
        if hello_sent.is_none_or(|at| at.elapsed() >= HELLO_EVERY) {
            link.send(&hello)?;
            hello_sent = Some(Instant::now());
        }
        match link.receive(Duration::from_millis(20))? {
            Some(ServerMessage::Welcome {
                player,
                tick_us,
                collision,
                map,
            }) => {
                emit(NetEvent::LoggedIn { battle_tag: None });
                emit(NetEvent::GameLinked);
                if !map.is_empty() {
                    emit(NetEvent::MapAnnounced { name: map });
                }
                emit(NetEvent::Game(GameEvent::SimulationRate {
                    tick: Duration::from_micros(u64::from(tick_us.max(1000))),
                }));
                emit(NetEvent::Game(GameEvent::WorldGeometry { collision }));
                break player;
            }
            Some(ServerMessage::Reject { reason }) => {
                return Err(format!("refusé par le serveur : {reason}"));
            }
            Some(ServerMessage::Bye { reason }) => {
                return Err(format!("le serveur ferme : {reason}"));
            }
            _ => {}
        }
    };

    let mut decoder = SnapshotDecoder::new(player);
    let mut unacknowledged: Vec<Command> = Vec::new();
    let mut commands_sent = Instant::now();
    let mut heard = Instant::now();
    let mut ping_id = 0u32;
    let mut pings: BTreeMap<u32, Instant> = BTreeMap::new();
    let mut last_ping = Instant::now() - PING_EVERY;
    let mut rtt: Option<Duration> = None;
    let mut count = 0u64;
    let mut last_tick = 0u32;
    let mut reported = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let mut fresh = false;
        for command in command_inbox.try_iter() {
            unacknowledged.push(command);
            fresh = true;
        }
        if unacknowledged.len() > MAX_UNACKNOWLEDGED {
            unacknowledged.drain(..unacknowledged.len() - MAX_UNACKNOWLEDGED);
        }
        if !unacknowledged.is_empty()
            && (fresh
                || unacknowledged.len() > MAX_COMMANDS
                || commands_sent.elapsed() >= COMMAND_RESEND)
        {
            // Les plus anciennes d'abord : le serveur les applique dans l'ordre.
            let batch = unacknowledged[..unacknowledged.len().min(MAX_COMMANDS)].to_vec();
            link.send(&ClientMessage::Commands(batch))?;
            commands_sent = Instant::now();
        }
        if last_ping.elapsed() >= PING_EVERY {
            ping_id = ping_id.wrapping_add(1);
            pings.insert(ping_id, Instant::now());
            while pings.len() > 8 {
                pings.pop_first();
            }
            link.send(&ClientMessage::Ping { id: ping_id })?;
            last_ping = Instant::now();
        }
        // Tous les datagrammes déjà arrivés, puis une courte attente.
        let mut wait = Duration::from_millis(2);
        while let Some(message) = link.receive(wait)? {
            wait = Duration::ZERO;
            heard = Instant::now();
            match message {
                ServerMessage::Snapshot {
                    tick,
                    acknowledged,
                    local,
                    weapon,
                    abilities,
                    shots,
                    entities,
                } => {
                    count += 1;
                    last_tick = tick;
                    unacknowledged.retain(|command| command.sequence > acknowledged);
                    for event in decoder.decode(
                        tick,
                        acknowledged,
                        (local, weapon, abilities),
                        shots,
                        entities,
                    ) {
                        emit(NetEvent::Game(event));
                    }
                }
                ServerMessage::Pong { id } => {
                    if let Some(sent) = pings.remove(&id) {
                        rtt = Some(sent.elapsed());
                    }
                }
                ServerMessage::Bye { reason } => {
                    return Err(format!("le serveur ferme : {reason}"));
                }
                // `Welcome` renvoyé (un `Hello` en retard) : déjà en partie.
                ServerMessage::Welcome { .. } | ServerMessage::Reject { .. } => {}
            }
        }
        if heard.elapsed() > SILENCE {
            return Err(format!("plus de nouvelles de {address} depuis 10 s"));
        }
        if reported.elapsed() >= Duration::from_secs(5) {
            emit(NetEvent::Frames {
                count,
                last: last_tick,
                messages: Vec::new(),
                world_bytes: 0,
                rtt_ms: rtt.map(|rtt| u32::try_from(rtt.as_millis()).unwrap_or(u32::MAX)),
                unacknowledged: Vec::new(),
            });
            count = 0;
            reported = Instant::now();
        }
    }
    let _ = link.send(&ClientMessage::Bye);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(id: EntityId, hero: &str, x: f32) -> EntitySnapshot {
        EntitySnapshot {
            id,
            hero: hero.into(),
            position: [x, 0.0, 0.0],
            yaw: 0.0,
            crouch: 0.0,
            health: 150,
            max_health: 200,
        }
    }

    #[test]
    fn snapshots_become_spawns_moves_and_despawns() {
        let mut decoder = SnapshotDecoder::new(1000);
        let local = (
            promethee_sim::PlayerState::default(),
            WeaponState::default(),
            AbilityState::default(),
        );
        let shot = |number| Shot {
            number,
            kind: Default::default(),
            shooter: 1000,
            from: [0.0; 3],
            to: [0.0; 3],
            normal: [0.0; 3],
            hit: None,
        };
        let first = decoder.decode(
            1,
            0,
            local,
            vec![shot(1), shot(2)],
            vec![entity(1000, "a", 0.0), entity(1001, "b", 1.0)],
        );
        assert!(matches!(
            first[0],
            GameEvent::LocalPlayer {
                id: 1000,
                acknowledged: 0,
                ..
            }
        ));
        let spawned = first
            .iter()
            .filter(|e| matches!(e, GameEvent::EntitySpawned { .. }))
            .count();
        assert_eq!(spawned, 2);
        // Plus ancien : ignoré.
        assert!(decoder.decode(1, 0, local, vec![], vec![]).is_empty());
        let second = decoder.decode(
            2,
            5,
            local,
            vec![shot(2), shot(3)],
            vec![entity(1000, "a", 0.5)],
        );
        let shots = |events: &[GameEvent]| -> Vec<u32> {
            let number = |e: &GameEvent| match e {
                GameEvent::Shot(shot) => Some(shot.number),
                _ => None,
            };
            events.iter().filter_map(number).collect()
        };
        assert_eq!(shots(&first), [1, 2]);
        assert_eq!(shots(&second), [3], "un tir répété ne compte qu'une fois");
        let health = |e: &GameEvent| matches!(e, GameEvent::EntityHealth { health: 150, .. });
        assert!(first.iter().any(health) && !second.iter().any(health));
        assert!(second.contains(&GameEvent::EntityDespawned { id: 1001 }));
        assert!(second.contains(&GameEvent::EntityMoved {
            id: 1000,
            tick: 2,
            state: EntityState {
                position: [0.5, 0.0, 0.0],
                yaw: 0.0,
                crouch: 0.0,
            }
        }));
        assert!(
            !second
                .iter()
                .any(|e| matches!(e, GameEvent::EntitySpawned { .. }))
        );
    }

    #[test]
    fn default_port_is_added() {
        assert_eq!(resolve("127.0.0.1").unwrap().port(), DEFAULT_PORT);
        assert_eq!(resolve("127.0.0.1:9000").unwrap().port(), 9000);
        assert_eq!(resolve("[::1]").unwrap().port(), DEFAULT_PORT);
    }
}
