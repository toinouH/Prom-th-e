// SPDX-License-Identifier: MIT
//! État du jeu côté client, sans fenêtre ni rendu.
//!
//! Le réseau (`client-net`) produit des événements neutres ; ce module en
//! tire le monde vu par le joueur ([`world::GameWorld`]) : entités
//! répliquées et leur interpolation ([`remote`]), horloge du serveur
//! ([`clock`]), joueur local prédit et corrigé ([`local`]). La coquille
//! Bevy (`crates/client`) le nourrit et en lit l'état ; le rendu
//! (`client-render`) n'en sait rien. Tout se teste en mémoire, y compris un
//! client sans fenêtre face à `promethee-server`.

pub mod clock;
pub mod local;
pub mod remote;
pub mod world;

pub use clock::ServerClock;
pub use local::{Flight, LocalPlayer, PlayerInput, Prediction, shown_crouch, shown_position};
pub use remote::{RemoteEntity, interpolate};
pub use world::{Change, GameWorld};
