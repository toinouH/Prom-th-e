// SPDX-License-Identifier: MIT
//! Protocole d'Overwatch 1.74 tel que le parle le serveur ORPHEUS.
//!
//! Le client se connecte directement au lobby d'ORPHEUS : pas de Battle.net
//! (ORPHEUS l'émule pour le vrai client, nous n'en avons pas besoin), pas de
//! secret côté client. Les codecs viennent de la crate `orpheus-wire` (MIT) ;
//! les schémas des messages viennent du runtime ORPHEUS que le joueur a
//! généré depuis son propre jeu, jamais de ce dépôt.
//!
//! - [`handshake`] : poignée de main du lobby ;
//! - [`lobby`] : trames chiffrées, connexion, Practice Range, passation ;
//! - [`game`] : lien UDP de partie ;
//! - [`world`] : partie « monde » des frames : synthétique (bouchon) ou
//!   ignorée (réplication et StateScript de la 1.74, pas encore décodés) ;
//! - [`session`] : tout l'enchaînement sur un thread, avec des événements.

pub mod channel;
pub mod game;
pub mod handshake;
pub mod lobby;
pub mod session;
pub mod world;

pub use orpheus_wire;
