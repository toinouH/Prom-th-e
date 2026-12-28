// SPDX-License-Identifier: MIT
//! Modèle interne : ce que le jeu reçoit du réseau, quel que soit le protocole.
//!
//! La couche jeu du client ne voit que ces événements, jamais un message JAM
//! ni un paquet. Chaque protocole a son adaptateur : celui d'ORPHEUS
//! ([`crate::orpheus`]) aujourd'hui, notre protocole natif plus tard.
//!
//! Les états d'entités sont datés au **tick du serveur** : le client les
//! range dans un tampon et les interpole au moment de l'affichage, sans que
//! le rythme du rendu ait d'importance.

use std::time::Duration;

pub use promethee_sim::abilities::AbilityState;
pub use promethee_sim::combat::{Hit, Shot, ShotKind, WeaponState};
pub use promethee_sim::{Command, PlayerState};

/// Identifiant d'entité attribué par le serveur.
pub type EntityId = u32;

/// Pas de simulation de la 1.74 (62,5 Hz), celui d'ORPHEUS.
pub const LEGACY_TICK: Duration = Duration::from_millis(16);

/// Apparence d'une entité. Seul le skin de base est affiché pour l'instant,
/// mais l'identifiant de skin reçu est conservé pour plus tard.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Appearance {
    /// Nom du héros, celui de son dossier `resources/heroes/<nom>/`.
    pub hero: String,
    /// Skin demandé par le serveur ; `None` = skin de base.
    pub skin: Option<u32>,
}

/// État d'une entité à un tick du serveur, dans le repère du jeu
/// (Y vers le haut, mètres).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityState {
    pub position: [f32; 3],
    /// Orientation autour de l'axe vertical, en radians (0 = face à +Z).
    pub yaw: f32,
    /// Accroupie, de 0 à 1.
    pub crouch: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum GameEvent {
    /// Pas de simulation annoncé par le serveur ; le client s'y cale.
    SimulationRate { tick: Duration },
    /// La partie commence sur cette map (GUID).
    MapLoad { map: u64 },
    /// Géométrie où le serveur simule le joueur : empreinte de son
    /// `collision.bin` (`CollisionMesh::checksum`), 0 pour un sol plat.
    /// Annoncée avant le premier état du joueur local, puis à chaque
    /// changement.
    WorldGeometry { collision: u64 },
    /// Une entité apparaît (ou change d'apparence).
    EntitySpawned {
        id: EntityId,
        appearance: Appearance,
    },
    /// Position d'une entité au tick `tick` du serveur.
    EntityMoved {
        id: EntityId,
        tick: u32,
        state: EntityState,
    },
    /// Une entité disparaît.
    EntityDespawned { id: EntityId },
    /// Le joueur local : son entité, la dernière commande traitée par le
    /// serveur et l'état qui en résulte (point de départ de la réconciliation).
    LocalPlayer {
        id: EntityId,
        acknowledged: u32,
        state: PlayerState,
        /// Son arme et ses capacités, si le serveur en gère.
        gear: Option<(WeaponState, AbilityState)>,
    },
    /// Points de vie d'une entité qui peut être touchée ; 0 : à terre.
    EntityHealth { id: EntityId, health: u16, max: u16 },
    /// Un tir jugé par le serveur (une seule fois chacun).
    Shot(Shot),
}
