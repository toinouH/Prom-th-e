// SPDX-License-Identifier: MIT
//! Session réseau sur son propre thread, quel que soit le protocole.
//!
//! Le jeu reçoit des [`NetEvent`] par un canal, envoie ses commandes par un
//! autre et peut arrêter la session. Le thread réseau ne dépend pas de la
//! boucle de la fenêtre : déplacer la fenêtre sous Windows ne coupe pas la
//! connexion. Chaque protocole fournit sa fonction `run` :
//! [`crate::orpheus::session`] et [`crate::native`].

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use crate::game::{Command, GameEvent};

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
    /// Le serveur natif annonce sa carte (dossier `resources/maps/<nom>/`).
    MapAnnounced { name: String },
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

/// Lance `run` sur le thread réseau ; sa fin (ou son erreur) devient
/// [`NetEvent::Ended`].
pub fn spawn<F>(run: F) -> SessionHandle
where
    F: FnOnce(&Sender<NetEvent>, &Receiver<Command>, &AtomicBool) -> Result<(), String>
        + Send
        + 'static,
{
    let (sender, events) = mpsc::channel();
    let (commands, command_inbox) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let thread = {
        let stop = stop.clone();
        thread::Builder::new()
            .name("promethee-net".into())
            .spawn(move || {
                let error = run(&sender, &command_inbox, &stop).err();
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
