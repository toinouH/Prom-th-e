// SPDX-License-Identifier: MIT
//! Réseau du client, en trois couches :
//!
//! 1. **Transport** ([`Transport`]) : un canal non fiable (datagrammes) et un
//!    canal fiable. Phase 1 : l'UDP chiffré d'ORPHEUS. Plus tard : QUIC et
//!    WebTransport, sans toucher aux couches du dessus.
//! 2. **Protocole** : [`native`], le protocole natif de Prométhée
//!    (`promethee-proto`, serveur `promethee-server`), et [`orpheus`], le
//!    protocole 1.74 du serveur ORPHEUS, basé sur la crate `orpheus-wire`
//!    (bureau uniquement pour l'instant). Chacun tourne dans une [`session`].
//! 3. **Jeu** : ne voit que des événements ([`game`]), jamais le protocole.

pub mod game;
pub mod loopback;
#[cfg(not(target_arch = "wasm32"))]
pub mod native;
#[cfg(not(target_arch = "wasm32"))]
pub mod orpheus;
#[cfg(not(target_arch = "wasm32"))]
pub mod session;

#[cfg(not(target_arch = "wasm32"))]
pub use promethee_proto::udp;

/// Canal d'un message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Channel {
    /// Peut être perdu, dupliqué ou arriver dans le désordre : état du jeu, entrées.
    Unreliable,
    /// Arrive une fois, dans l'ordre : lobby, chat, commandes, téléchargements.
    Reliable,
}

/// Message reçu par un transport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Received {
    pub channel: Channel,
    pub payload: Vec<u8>,
}

/// Couche de transport, indépendante du protocole.
pub trait Transport {
    type Error: std::error::Error + Send + Sync + 'static;

    /// Envoie un message sur le canal demandé.
    fn send(&mut self, channel: Channel, payload: &[u8]) -> Result<(), Self::Error>;

    /// Renvoie le prochain message reçu, sans bloquer.
    fn poll(&mut self) -> Result<Option<Received>, Self::Error>;

    /// Taille maximale d'un message non fiable, en octets.
    fn max_datagram_size(&self) -> usize;
}
