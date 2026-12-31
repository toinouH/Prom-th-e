// SPDX-License-Identifier: MIT
//! Serveur de Prométhée, protocole natif (`promethee-proto`).
//!
//! Une seule partie, sur un seul thread : à chaque pas (62,5 Hz par défaut),
//! le serveur lit les datagrammes reçus, applique les commandes des joueurs
//! avec la même simulation que la prédiction du client (`promethee-sim`),
//! puis envoie à chacun un `Snapshot` complet. Né du serveur bouchon
//! (`orpheus-bouchon`), dont il reprend la simulation et l'apparition, sans
//! rien du protocole d'Overwatch.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use promethee_kits::range::RangeFile;
use promethee_proto::udp::receive_within;
use promethee_proto::{
    ClientMessage, EntityId, EntitySnapshot, MAX_DATAGRAM, MAX_SHOTS, ServerMessage,
};
use promethee_sim::abilities::{Abilities, Effect, step_hero};
use promethee_sim::arena::{Arena, BOT_HEALTH, BOT_HERO, Fighter};
use promethee_sim::collision::{CollisionMesh, SPAWN_CLEARANCE};
use promethee_sim::combat::{Shot, WeaponState};
use promethee_sim::heroes::Kit;
use promethee_sim::{Command, PlayerState};

/// Pas de simulation par défaut (62,5 Hz).
pub const DEFAULT_TICK: Duration = Duration::from_millis(16);
/// Un joueur muet plus longtemps est retiré.
pub const SILENCE: Duration = Duration::from_secs(10);
/// Premier identifiant d'entité des joueurs.
const FIRST_PLAYER: EntityId = 1000;
/// Commandes appliquées au plus par joueur et par pas : de quoi rattraper un
/// retard, pas de quoi accélérer en envoyant trop de commandes.
const MAX_COMMANDS_PER_TICK: usize = 8;
/// Un tir est répété pendant ce nombre de pas, au cas où un datagramme se perd.
const SHOT_REPEATS: u32 = 6;

/// Réglages du serveur.
#[derive(Clone)]
pub struct Config {
    pub bind: IpAddr,
    pub port: u16,
    pub tick: Duration,
    /// Géométrie de collision de la carte ; `None` : sol plat.
    pub collision: Option<Arc<CollisionMesh>>,
    /// Nom de la carte annoncé aux clients (dossier `resources/maps/<nom>/`).
    pub map: String,
    /// Dossier des héros (`resources/heroes`) : leurs capacités extraites
    /// (`abilities.json`) y sont lues. `None` : les valeurs de Prométhée.
    pub heroes: Option<PathBuf>,
    pub max_players: usize,
    /// Robots d'entraînement, quand la carte ne dit pas où sont les siens.
    pub bots: usize,
    /// Robots et point de départ de la carte (`range.json`).
    pub range: Option<RangeFile>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            port: promethee_proto::DEFAULT_PORT,
            tick: DEFAULT_TICK,
            collision: None,
            map: String::new(),
            heroes: None,
            max_players: 16,
            bots: 0,
            range: None,
        }
    }
}

impl Config {
    /// Empreinte de la géométrie annoncée aux clients (0 : sol plat).
    pub fn collision_checksum(&self) -> u64 {
        self.collision.as_ref().map_or(0, |mesh| mesh.checksum())
    }

    /// Hauteur du sol en (x, z), 0 sur un sol plat.
    fn floor(&self, x: f32, z: f32) -> Option<f32> {
        match &self.collision {
            None => Some(0.0),
            Some(mesh) => mesh.spawn_floor(x, z, SPAWN_CLEARANCE),
        }
    }

    /// Point d'apparition du `n`-ième joueur : devant l'origine, un peu
    /// décalé, sur le sol de la carte (sinon sur celui de l'origine).
    fn spawn_point(&self, n: u32) -> PlayerState {
        let offset = (n % 8) as f32 - 3.5;
        if let Some(start) = self.range.as_ref().and_then(|range| range.start) {
            // En rang, face aux robots.
            let (sin, cos) = start.yaw.sin_cos();
            let [x, y, z] = start.position;
            let side = offset * 0.4;
            return PlayerState {
                yaw: start.yaw,
                ..PlayerState::at([x + cos * side, y + 0.1, z - sin * side])
            };
        }
        match self.floor(offset, -5.0) {
            Some(y) => PlayerState::at([offset, y, -5.0]),
            None => PlayerState::at([0.0, self.floor(0.0, 0.0).unwrap_or(0.0), 0.0]),
        }
    }
}

/// Ce qui se passe sur le serveur, pour le journal et les tests.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Joined {
        id: EntityId,
        address: SocketAddr,
        name: String,
        hero: String,
    },
    Refused {
        address: SocketAddr,
        reason: String,
    },
    Left {
        id: EntityId,
        name: String,
        reason: String,
    },
    /// Fichier ignoré ; les valeurs de Prométhée servent à la place.
    Problem(String),
}

struct Player {
    id: EntityId,
    name: String,
    hero: String,
    kit: Arc<Kit>,
    state: PlayerState,
    weapon: WeaponState,
    abilities: Abilities,
    /// Où il se relève, et dans combien de secondes s'il est à terre.
    home: PlayerState,
    down: f32,
    /// Dernière commande appliquée (0 : aucune).
    last_command: u32,
    /// Commandes reçues, pas encore appliquées, dans l'ordre.
    pending: Vec<Command>,
    heard: Instant,
}

/// Serveur lancé sur son thread.
pub struct Server {
    pub address: SocketAddr,
    pub events: Receiver<Event>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<io::Result<()>>>,
}

impl Server {
    /// Ouvre le port et lance la partie.
    pub fn start(config: Config) -> io::Result<Self> {
        let socket = UdpSocket::bind(SocketAddr::new(config.bind, config.port))?;
        socket.set_nonblocking(true)?;
        let address = socket.local_addr()?;
        let (sender, events) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = stop.clone();
            thread::Builder::new()
                .name("promethee-server".into())
                .spawn(move || Game::new(config, socket, sender).run(&stop))?
        };
        Ok(Self {
            address,
            events,
            stop,
            thread: Some(thread),
        })
    }

    /// Arrête la partie (les joueurs reçoivent `Bye`) et attend le thread.
    pub fn stop(&mut self) -> io::Result<()> {
        self.stop.store(true, Ordering::Relaxed);
        match self.thread.take().map(JoinHandle::join) {
            Some(Ok(result)) => result,
            Some(Err(_)) => Err(io::Error::other("thread du serveur interrompu")),
            None => Ok(()),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

struct Game {
    config: Config,
    socket: UdpSocket,
    events: Sender<Event>,
    players: HashMap<SocketAddr, Player>,
    next_id: EntityId,
    joined: u32,
    tick: u32,
    arena: Arena,
    /// Derniers tirs, avec le pas où ils sont partis.
    shots: Vec<(u32, Shot)>,
}

impl Game {
    fn new(config: Config, socket: UdpSocket, events: Sender<Event>) -> Self {
        let spawn = config.spawn_point(0).position;
        let world = config.collision.as_deref();
        let arena = match &config.range {
            Some(range) => range.arena(world),
            None => Arena::new(config.bots, world, spawn),
        };
        Self {
            arena,
            shots: Vec::new(),
            config,
            socket,
            events,
            players: HashMap::new(),
            next_id: FIRST_PLAYER,
            joined: 0,
            tick: 0,
        }
    }

    fn run(mut self, stop: &AtomicBool) -> io::Result<()> {
        let mut next = Instant::now() + self.config.tick;
        let mut buffer = [0u8; MAX_DATAGRAM + 1];
        while !stop.load(Ordering::Relaxed) {
            // Lecture jusqu'au pas suivant.
            loop {
                let now = Instant::now();
                if now >= next {
                    break;
                }
                match receive_within(&self.socket, &mut buffer, next - now) {
                    Ok(Some((size, from))) => self.receive(&buffer[..size], from),
                    Ok(None) => {}
                    // Windows : un datagramme précédent n'a pas trouvé de
                    // destinataire.
                    Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
                    Err(e) => return Err(e),
                }
            }
            self.step();
            next += self.config.tick;
            // Gel (machine en veille, débogueur) : on repart d'ici.
            if Instant::now() > next + self.config.tick * 8 {
                next = Instant::now() + self.config.tick;
            }
        }
        for address in self.players.keys().copied().collect::<Vec<_>>() {
            self.send(
                address,
                &ServerMessage::Bye {
                    reason: "arrêt du serveur".into(),
                },
            );
        }
        Ok(())
    }

    fn send(&self, to: SocketAddr, message: &ServerMessage) {
        if let Ok(bytes) = message.encode() {
            let _ = self.socket.send_to(&bytes, to);
        }
    }

    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn receive(&mut self, datagram: &[u8], from: SocketAddr) {
        let Ok(message) = ClientMessage::decode(datagram) else {
            return;
        };
        match message {
            ClientMessage::Hello { name, hero } => self.hello(from, name, hero),
            ClientMessage::Commands(commands) => {
                if let Some(player) = self.players.get_mut(&from) {
                    player.heard = Instant::now();
                    let newest = player
                        .pending
                        .last()
                        .map_or(player.last_command, |c| c.sequence);
                    player
                        .pending
                        .extend(commands.into_iter().filter(|c| c.sequence > newest));
                    // Pas plus d'une seconde de commandes en attente.
                    let cap = (1.0 / self.config.tick.as_secs_f32()) as usize;
                    if player.pending.len() > cap {
                        player.pending.drain(..player.pending.len() - cap);
                    }
                }
            }
            ClientMessage::Ping { id } => {
                if let Some(player) = self.players.get_mut(&from) {
                    player.heard = Instant::now();
                    self.send(from, &ServerMessage::Pong { id });
                }
            }
            ClientMessage::Bye => {
                if let Some(player) = self.players.remove(&from) {
                    self.emit(Event::Left {
                        id: player.id,
                        name: player.name,
                        reason: "parti".into(),
                    });
                }
            }
        }
    }

    fn welcome(&self, to: SocketAddr, player: EntityId) {
        self.send(
            to,
            &ServerMessage::Welcome {
                player,
                tick_us: u32::try_from(self.config.tick.as_micros()).unwrap_or(u32::MAX),
                collision: self.config.collision_checksum(),
                map: self.config.map.clone(),
            },
        );
    }

    fn hello(&mut self, from: SocketAddr, name: String, hero: String) {
        // `Hello` renvoyé : le `Welcome` s'est perdu.
        if let Some(player) = self.players.get_mut(&from) {
            player.heard = Instant::now();
            let id = player.id;
            self.welcome(from, id);
            return;
        }
        let refuse = |reason: &str| {
            self.send(
                from,
                &ServerMessage::Reject {
                    reason: reason.into(),
                },
            );
            self.emit(Event::Refused {
                address: from,
                reason: reason.into(),
            });
        };
        if !valid_hero(&hero) {
            return refuse("nom de héros invalide (minuscules, chiffres, _ et -)");
        }
        if self.players.len() >= self.config.max_players {
            return refuse("serveur plein");
        }
        let id = self.next_id;
        self.next_id += 1;
        let state = self.config.spawn_point(self.joined);
        self.joined += 1;
        let folder = self.config.heroes.as_ref().map(|heroes| heroes.join(&hero));
        let (kit, problem) = promethee_kits::load(&folder.unwrap_or_default(), &hero);
        if let Some(problem) = problem {
            self.emit(Event::Problem(format!("héros « {hero} » : {problem}")));
        }
        self.players.insert(
            from,
            Player {
                id,
                name: name.clone(),
                hero: hero.clone(),
                state,
                home: state,
                down: 0.0,
                weapon: WeaponState::full(&kit.weapon),
                abilities: Abilities::full(&kit),
                kit,
                last_command: 0,
                pending: Vec::new(),
                heard: Instant::now(),
            },
        );
        self.welcome(from, id);
        self.emit(Event::Joined {
            id,
            address: from,
            name,
            hero,
        });
    }

    fn step(&mut self) {
        let dt = self.config.tick.as_secs_f32();
        let now = Instant::now();
        let silent: Vec<SocketAddr> = self
            .players
            .iter()
            .filter(|(_, p)| now - p.heard > SILENCE)
            .map(|(a, _)| *a)
            .collect();
        for address in silent {
            if let Some(player) = self.players.remove(&address) {
                self.send(
                    address,
                    &ServerMessage::Bye {
                        reason: "silence trop long".into(),
                    },
                );
                self.emit(Event::Left {
                    id: player.id,
                    name: player.name,
                    reason: "silence trop long".into(),
                });
            }
        }
        let world = self.config.collision.clone();
        for player in self.players.values_mut() {
            let count = player.pending.len().min(MAX_COMMANDS_PER_TICK);
            for command in player.pending.drain(..count) {
                let gear = (&mut player.weapon, &mut player.abilities);
                let world = world.as_deref();
                let (state, fired) =
                    step_hero(&player.state, gear, &player.kit, &command, dt, world);
                player.state = state;
                player.last_command = command.sequence;
                if fired.bullet {
                    let gear = (&*player.kit, &player.abilities);
                    let shot = self
                        .arena
                        .fire(player.id, &player.state, gear, command.seen, world);
                    player.abilities.earn(&player.kit, shot.charge());
                    self.shots.push((self.tick, shot));
                }
                if let Some(rockets) = player.kit.rockets.as_ref().filter(|_| fired.rocket) {
                    let shot = self.arena.launch(
                        player.id,
                        &player.state,
                        rockets,
                        &player.kit.mover,
                        world,
                    );
                    self.shots.push((self.tick, shot));
                }
                let laid = player.kit.abilities.iter().flatten();
                let mut laid = laid.filter(|ability| ability.button == fired.ability);
                if let Some(Effect::Field(field)) = laid.next().map(|ability| ability.effect) {
                    let shot = self.arena.lay(player.id, &player.state, &field, world);
                    self.shots.push((self.tick, shot));
                }
                let ultimate = player.kit.ultimate.as_ref().filter(|_| fired.ultimate);
                if let Some(bomb) = ultimate.and_then(|ultimate| ultimate.effect.bomb()) {
                    let mover = &player.kit.mover;
                    let shot = self.arena.throw(player.id, &player.state, &bomb, mover);
                    self.shots.push((self.tick, shot));
                }
            }
        }
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        let mut fighters: Vec<Fighter> = self
            .players
            .values()
            .map(|player| Fighter {
                id: player.id,
                feet: player.state.position,
                health: player.kit.health,
                hurt: player.abilities.state.hurt,
                down: player.down,
                back: false,
            })
            .collect();
        let blasts = self.arena.step(tick, dt, world.as_deref(), &mut fighters);
        for player in self.players.values_mut() {
            if let Some(fighter) = fighters.iter().find(|fighter| fighter.id == player.id) {
                player.abilities.state.hurt = fighter.hurt;
                player.down = fighter.down;
                if fighter.back {
                    let charge = player.abilities.state.charge;
                    player.state = player.home;
                    player.weapon = WeaponState::full(&player.kit.weapon);
                    player.abilities = Abilities::full(&player.kit);
                    player.abilities.state.charge = charge;
                }
            }
            let own = blasts.iter().filter(|shot| shot.shooter == player.id);
            let dealt: f32 = own.map(Shot::charge).sum();
            player.abilities.earn(&player.kit, dealt);
        }
        self.shots
            .extend(blasts.into_iter().map(|shot| (tick, shot)));
        self.shots
            .retain(|(at, _)| tick.wrapping_sub(*at) <= SHOT_REPEATS);
        let mut entities: Vec<EntitySnapshot> = self
            .players
            .values()
            .map(|p| EntitySnapshot {
                id: p.id,
                hero: p.hero.clone(),
                position: p.state.position,
                yaw: p.state.yaw,
                crouch: p.state.crouch,
                health: 0,
                max_health: 0,
            })
            .chain(self.arena.bots.iter().map(|bot| EntitySnapshot {
                id: bot.id,
                hero: BOT_HERO.into(),
                position: bot.state.position,
                yaw: bot.state.yaw,
                crouch: bot.state.crouch,
                health: bot.health,
                max_health: BOT_HEALTH,
            }))
            .collect();
        entities.sort_by_key(|e| e.id);
        for (address, player) in &self.players {
            // Le joueur lui-même d'abord, puis les autres tant qu'ils tiennent.
            let mut list = Vec::with_capacity(entities.len());
            list.extend(entities.iter().filter(|e| e.id == player.id).cloned());
            list.extend(entities.iter().filter(|e| e.id != player.id).cloned());
            // Trop de tirs : les siens d'abord, puis les plus récents.
            let mut shots: Vec<Shot> = self.shots.iter().map(|(_, shot)| *shot).collect();
            shots.sort_by_key(|s| (s.shooter != player.id, std::cmp::Reverse(s.number)));
            shots.truncate(MAX_SHOTS);
            shots.sort_by_key(|s| s.number);
            list.truncate(promethee_proto::fitting(&list, shots.len()));
            self.send(
                *address,
                &ServerMessage::Snapshot {
                    tick: self.tick,
                    acknowledged: player.last_command,
                    local: player.state,
                    weapon: player.weapon,
                    abilities: player.abilities.state,
                    shots,
                    entities: list,
                },
            );
        }
    }
}

/// Même règle que les noms de paquets : minuscules ASCII, chiffres, `_`, `-`.
pub fn valid_hero(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= promethee_proto::MAX_HERO
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hero_names_follow_the_package_rule() {
        assert!(valid_hero("soldier-76"));
        assert!(!valid_hero("Soldier: 76"));
        assert!(!valid_hero(""));
    }

    #[test]
    fn players_spawn_side_by_side_on_a_flat_floor() {
        let config = Config::default();
        let (a, b) = (config.spawn_point(0), config.spawn_point(1));
        assert_eq!(a.position[1], 0.0);
        assert_eq!(b.position[0] - a.position[0], 1.0);
    }
}
