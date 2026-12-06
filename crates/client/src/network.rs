// SPDX-License-Identifier: MIT
//! Connexion à un serveur ORPHEUS au démarrage (bureau uniquement).
//!
//! La session tourne sur son propre thread (`client_net::orpheus::session`) ;
//! ce plugin journalise chaque étape et l'affiche dans le titre de la fenêtre.
//! Le monde reçu n'est pas encore affiché : le StateScript est bouchonné.

use std::sync::Mutex;

use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use client_net::game::GameEvent;

use crate::sandbox::CommandOutbox;
use crate::sim::GameInbox;
use client_net::orpheus::session::{self, NetEvent, SessionConfig, SessionHandle};

pub struct NetworkPlugin {
    pub config: SessionConfig,
}

#[derive(Resource)]
struct Session(Mutex<SessionHandle>);

/// Dernier état connu, pour le titre de la fenêtre.
#[derive(Resource, Default, Debug, Clone, PartialEq, Eq)]
pub struct NetStatus(pub String);

impl Plugin for NetworkPlugin {
    fn build(&self, app: &mut App) {
        info!(
            "connexion au serveur ORPHEUS {} (runtime : {})",
            self.config.lobby,
            self.config.runtime.display()
        );
        let handle = session::spawn(self.config.clone());
        app.insert_resource(Session(Mutex::new(handle)))
            .init_resource::<NetStatus>()
            .add_systems(Update, (receive_events, show_status).chain())
            .add_systems(PostUpdate, send_commands);
    }
}

/// Texte court d'un événement, pour le titre ; `None` : pas de changement.
pub fn describe(event: &NetEvent) -> Option<String> {
    Some(match event {
        NetEvent::Connecting { lobby } => format!("connexion à {lobby}…"),
        NetEvent::LobbyConnected => "lobby joint".into(),
        NetEvent::LoggedIn { battle_tag } => match battle_tag {
            Some(tag) => format!("connecté : {tag}"),
            None => "connecté".into(),
        },
        NetEvent::PracticeRequested => "Practice Range demandée…".into(),
        NetEvent::Handoff { host, port } => format!("partie sur {host}:{port}…"),
        NetEvent::GameLinked => "en partie".into(),
        NetEvent::LoadMap { map } => format!("en partie, map {map:016X}"),
        NetEvent::Frames { .. } | NetEvent::FirstMessage { .. } | NetEvent::Game(_) => return None,
        NetEvent::Ended { error: None } => "déconnecté".into(),
        NetEvent::Ended { error: Some(error) } => format!("hors ligne : {error}"),
    })
}

fn receive_events(
    session: Res<Session>,
    mut status: ResMut<NetStatus>,
    mut inbox: ResMut<GameInbox>,
) {
    let Ok(handle) = session.0.lock() else {
        return;
    };
    for event in handle.events.try_iter() {
        if let NetEvent::Game(game) = &event {
            inbox.0.push(game.clone());
        }
        match &event {
            NetEvent::Ended { error: Some(error) } => error!("réseau : {error}"),
            NetEvent::Frames {
                count,
                last,
                messages,
                world_bytes,
                rtt_ms,
                unacknowledged,
            } => {
                let messages: Vec<String> =
                    messages.iter().map(|(id, n)| format!("{id}×{n}")).collect();
                info!(
                    "réseau : {count} frames (dernière n° {last}), messages [{}], \
                     {world_bytes} octets de monde non décodés, ping {}, non acquittés {unacknowledged:?}",
                    messages.join(" "),
                    rtt_ms.map_or("?".to_owned(), |ms| format!("{ms} ms")),
                );
            }
            // Déplacements et état du joueur local (une fois par frame) :
            // bien trop fréquents pour le journal.
            NetEvent::Game(GameEvent::EntityMoved { .. } | GameEvent::LocalPlayer { .. }) => {}
            other => info!("réseau : {other:?}"),
        }
        if let Some(text) = describe(&event) {
            status.0 = text;
        }
    }
}

/// Envoie au thread réseau les commandes du joueur produites par la simulation.
fn send_commands(session: Res<Session>, mut outbox: ResMut<CommandOutbox>) {
    if outbox.0.is_empty() {
        return;
    }
    if let Ok(handle) = session.0.lock() {
        for command in outbox.0.drain(..) {
            let _ = handle.commands.send(command);
        }
    }
}

fn show_status(status: Res<NetStatus>, mut windows: Query<&mut Window, With<PrimaryWindow>>) {
    if !status.is_changed() {
        return;
    }
    for mut window in &mut windows {
        window.title = if status.0.is_empty() {
            "Prométhée".into()
        } else {
            format!("Prométhée — {}", status.0)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_follow_the_session() {
        assert_eq!(
            describe(&NetEvent::LoggedIn {
                battle_tag: Some("Joueur#1234".into())
            })
            .unwrap(),
            "connecté : Joueur#1234"
        );
        assert_eq!(describe(&NetEvent::FirstMessage { id: 20302 }), None);
        assert!(
            describe(&NetEvent::Ended {
                error: Some("refus".into())
            })
            .unwrap()
            .contains("refus")
        );
    }
}
