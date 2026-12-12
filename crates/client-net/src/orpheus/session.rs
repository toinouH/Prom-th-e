// SPDX-License-Identifier: MIT
//! Session complète avec un serveur ORPHEUS, sur un thread à part.
//!
//! lobby → connexion → Practice Range → passation → lien UDP → frames.
//! Le jeu reçoit des [`NetEvent`] par un canal et peut arrêter la session.
//! Le thread réseau ne dépend pas de la boucle de la fenêtre : déplacer la
//! fenêtre sous Windows ne coupe pas la connexion.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use orpheus_wire::jam_codec::{Schemas, Value};

use super::game::GameLink;
use super::lobby::Lobby;
use super::world;
use super::world::WorldDecoder;
use crate::game::{Command, GameEvent, LEGACY_TICK};

/// Schémas des messages du lobby dans un runtime ORPHEUS.
pub const LOBBY_SCHEMAS: &str = "data/schemas_174.json";
/// Schémas des messages de partie dans un runtime ORPHEUS.
pub const GAME_SCHEMAS: &str = "data/game_schemas_174.json";

/// Réglages d'une session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionConfig {
    /// Adresse du lobby, `hôte:port` (port par défaut d'ORPHEUS : 3724).
    pub lobby: String,
    /// Nom du joueur ; vide = compte local par défaut (serveur sur la même machine).
    pub name: String,
    /// Dossier du runtime ORPHEUS du joueur (schémas extraits de son jeu).
    pub runtime: PathBuf,
    /// Héros joué (envoyé au bouchon avec les commandes).
    pub hero: String,
}

/// Étapes et nouvelles de la session, dans l'ordre où elles arrivent.
#[derive(Clone, Debug, PartialEq)]
pub enum NetEvent {
    /// Schémas chargés, connexion TCP en cours.
    Connecting { lobby: String },
    /// Poignée de main faite, groupes annoncés.
    LobbyConnected,
    /// Connexion acceptée ; `battle_tag` si le serveur l'a donné.
    LoggedIn { battle_tag: Option<String> },
    /// Practice Range demandée.
    PracticeRequested,
    /// Billet reçu : partie sur `host:port`.
    Handoff { host: String, port: u16 },
    /// Lien UDP ouvert.
    GameLinked,
    /// Événement de jeu (modèle interne, indépendant du protocole).
    Game(GameEvent),
    /// Le serveur demande de charger une map (GUID) ; le client confirme aussitôt.
    LoadMap { map: u64 },
    /// Premier message de partie reçu avec cet identifiant (suivi de l'entrée en jeu).
    FirstMessage { id: u32 },
    /// Bilan depuis le dernier rapport (toutes les 5 s).
    Frames {
        count: u64,
        last: u32,
        /// Messages reçus par identifiant.
        messages: Vec<(u32, u32)>,
        /// Octets de monde reçus mais pas encore décodés (StateScript bouchonné).
        world_bytes: u64,
        /// Aller-retour mesuré par ping, en millisecondes.
        rtt_ms: Option<u32>,
        /// Messages fiables envoyés pas encore acquittés.
        unacknowledged: Vec<u32>,
    },
    /// Fin de session, avec la raison si c'est une erreur.
    Ended { error: Option<String> },
}

/// Session lancée : événements à lire, arrêt à la demande.
pub struct SessionHandle {
    pub events: Receiver<NetEvent>,
    /// Commandes du joueur, une par pas de simulation.
    pub commands: Sender<Command>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl SessionHandle {
    /// Demande l'arrêt et attend la fin du thread (FIN envoyé au serveur).
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Charge les schémas du runtime.
pub fn load_schemas(runtime: &Path) -> Result<(Arc<Schemas>, Arc<Schemas>), String> {
    let load = |relative: &str| {
        let path = runtime.join(relative);
        Schemas::load(&path)
            .map(Arc::new)
            .map_err(|error| format!("{} : {error}", path.display()))
    };
    Ok((load(LOBBY_SCHEMAS)?, load(GAME_SCHEMAS)?))
}

/// Lance la session sur son propre thread.
pub fn spawn(config: SessionConfig) -> SessionHandle {
    let (sender, events) = mpsc::channel();
    let (commands, command_inbox) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let thread = {
        let stop = stop.clone();
        thread::Builder::new()
            .name("promethee-net".into())
            .spawn(move || {
                let error = run(&config, &sender, &command_inbox, &stop).err();
                let _ = sender.send(NetEvent::Ended { error });
            })
            .expect("création du thread réseau")
    };
    SessionHandle {
        events,
        commands,
        stop,
        thread: Some(thread),
    }
}

/// Renvoi des commandes non acquittées.
const COMMAND_RESEND: std::time::Duration = std::time::Duration::from_millis(50);
/// Commandes gardées au plus en attente d'acquittement.
const MAX_UNACKNOWLEDGED: usize = 1024;

fn run(
    config: &SessionConfig,
    events: &Sender<NetEvent>,
    command_inbox: &Receiver<Command>,
    stop: &AtomicBool,
) -> Result<(), String> {
    let emit = |event| {
        let _ = events.send(event);
    };
    let (lobby_schemas, game_schemas) = load_schemas(&config.runtime)?;
    emit(NetEvent::Connecting {
        lobby: config.lobby.clone(),
    });
    let mut lobby =
        Lobby::connect(config.lobby.as_str(), lobby_schemas).map_err(|e| e.to_string())?;
    emit(NetEvent::LobbyConnected);

    let hello = lobby.login(&config.name).map_err(|e| e.to_string())?;
    let battle_tag = match hello.get(&0xa8) {
        Some(Value::String(tag)) => Some(tag.clone()),
        _ => None,
    };
    emit(NetEvent::LoggedIn { battle_tag });

    emit(NetEvent::PracticeRequested);
    let handoff = lobby.request_practice().map_err(|e| e.to_string())?;
    emit(NetEvent::Handoff {
        host: handoff.host.clone(),
        port: handoff.port,
    });

    let lobby_host = lobby.address.ip().to_string();
    let mut link =
        GameLink::connect(&handoff, &lobby_host, game_schemas).map_err(|e| e.to_string())?;
    emit(NetEvent::GameLinked);
    // La 1.74 simule à 62,5 Hz ; un monde synthétique peut annoncer un autre pas.
    emit(NetEvent::Game(GameEvent::SimulationRate {
        tick: LEGACY_TICK,
    }));

    // Le lobby reste ouvert pendant la partie (lectures non bloquantes).
    let mut world = WorldDecoder::default();
    let mut seen = std::collections::BTreeSet::new();
    let mut counts = std::collections::BTreeMap::<u32, u32>::new();
    let mut reported = std::time::Instant::now();
    let mut count = 0;
    let mut last = 0;
    let mut world_bytes = world.ignored_bytes;
    let mut unacknowledged: Vec<Command> = Vec::new();
    let mut last_commands_sent = std::time::Instant::now();
    while !stop.load(Ordering::Relaxed) {
        // Commandes du joueur : envoyées seulement au bouchon (monde synthétique),
        // jamais à un vrai ORPHEUS, qui attend le format de la 1.74.
        let mut fresh = false;
        for command in command_inbox.try_iter() {
            unacknowledged.push(command);
            fresh = true;
        }
        if unacknowledged.len() > MAX_UNACKNOWLEDGED {
            unacknowledged.drain(..unacknowledged.len() - MAX_UNACKNOWLEDGED);
        }
        // Nouvelles commandes, retard à rattraper (plus d'un bloc en
        // attente), ou renvoi des non acquittées toutes les 50 ms.
        let due = fresh
            || unacknowledged.len() > world::MAX_COMMANDS
            || last_commands_sent.elapsed() >= COMMAND_RESEND;
        let tail = (due && !unacknowledged.is_empty() && world.synthetic_server()).then(|| {
            last_commands_sent = std::time::Instant::now();
            world::encode_commands(&config.hero, &unacknowledged)
        });
        for frame in link
            .poll(&mut world, tail.as_deref())
            .map_err(|e| e.to_string())?
        {
            count += 1;
            last = frame.frame;
            if let Some(map) = frame.load_map {
                emit(NetEvent::LoadMap { map });
                emit(NetEvent::Game(GameEvent::MapLoad { map }));
            }
            for message in &frame.messages {
                *counts.entry(message.id).or_default() += 1;
                if seen.insert(message.id) {
                    emit(NetEvent::FirstMessage { id: message.id });
                }
            }
        }
        for event in world.events.drain(..) {
            if let GameEvent::LocalPlayer { acknowledged, .. } = &event {
                unacknowledged.retain(|command| command.sequence > *acknowledged);
            }
            emit(NetEvent::Game(event));
        }
        lobby.keepalive().map_err(|e| e.to_string())?;
        if count > 0 && reported.elapsed().as_secs() >= 5 {
            emit(NetEvent::Frames {
                count,
                last,
                messages: std::mem::take(&mut counts).into_iter().collect(),
                world_bytes: world.ignored_bytes - world_bytes,
                rtt_ms: link
                    .rtt
                    .map(|rtt| u32::try_from(rtt.as_millis()).unwrap_or(u32::MAX)),
                unacknowledged: link.unacknowledged(),
            });
            world_bytes = world.ignored_bytes;
            count = 0;
            reported = std::time::Instant::now();
        }
    }
    link.close();
    Ok(())
}
