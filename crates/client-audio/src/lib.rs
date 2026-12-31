// SPDX-License-Identifier: MIT
//! Son du jeu.
//!
//! Le jeu écrit des [`Play`] et tient [`Ears`] à jour ; le reste se passe ici.
//! Chaque son est placé dans l'espace, étouffé par ce qui le cache
//! ([`space::heard`]), et renvoyé par le lieu où l'on écoute ([`space::Probe`]).
//! [`Audio`] choisit le volume et le profil d'écoute.
//!
//! Le moteur est Firewheel, par `bevy_seedling`. Dans le navigateur, les mêmes
//! ordres ne font rien pour l'instant.

#[cfg(not(target_arch = "wasm32"))]
mod engine;
#[cfg(not(target_arch = "wasm32"))]
mod recorded;
pub mod space;
pub mod synth;

use std::collections::HashMap;
use std::sync::Arc;

use bevy::prelude::*;
use client_assets::sounds::SoundFile;
use promethee_sim::collision::CollisionMesh;
use serde::{Deserialize, Serialize};

/// Ce qui peut s'entendre.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sound {
    Shot,
    Launch,
    /// Balle dans le décor.
    Impact,
    /// Touche confirmée, au corps puis à la tête.
    Hit,
    Headshot,
    Downed,
    Reload,
    Step,
    Sprint,
    /// Pas accroupi.
    Sneak,
    Jump,
    Land,
    Dash,
    Rewind,
    /// Fin du retour en arrière.
    Return,
    Throw,
    /// Bombe collée, qui bipe jusqu'à l'explosion ([`Self::Burst`]).
    Stick,
    /// Explosion d'une roquette.
    Blast,
    Burst,
    /// Champ de soins, tant qu'il dure.
    Field,
}

impl Sound {
    pub const ALL: [Self; 20] = [
        Self::Shot,
        Self::Launch,
        Self::Impact,
        Self::Hit,
        Self::Headshot,
        Self::Downed,
        Self::Reload,
        Self::Step,
        Self::Sprint,
        Self::Sneak,
        Self::Jump,
        Self::Land,
        Self::Dash,
        Self::Rewind,
        Self::Return,
        Self::Throw,
        Self::Stick,
        Self::Blast,
        Self::Burst,
        Self::Field,
    ];

    /// Son nom dans le paquet d'un héros (`sounds.json`) ; `None` : le jeu n'en
    /// a pas que l'on sache reconnaître.
    fn role(self) -> Option<&'static str> {
        Some(match self {
            Self::Shot => "shot",
            Self::Impact => "impact",
            Self::Hit | Self::Headshot => "hit",
            Self::Reload => "reload",
            Self::Step => "step",
            Self::Sprint => "sprint",
            Self::Sneak => "sneak",
            Self::Jump => "jump",
            Self::Land => "land",
            Self::Dash => "dash",
            Self::Rewind => "rewind",
            Self::Return => "return",
            Self::Throw => "throw",
            Self::Stick => "stick",
            Self::Burst => "blast",
            Self::Field => "field",
            Self::Launch => "launch",
            Self::Blast => "explosion",
            Self::Downed => return None,
        })
    }

    /// Un signal pour le joueur, pas un bruit du monde : ni place, ni écho.
    fn is_signal(self) -> bool {
        matches!(self, Self::Hit | Self::Headshot | Self::Downed)
    }

    /// Le curseur qui le règle.
    fn family(self) -> Family {
        match self {
            Self::Shot | Self::Launch | Self::Reload => Family::Weapons,
            Self::Impact | Self::Blast => Family::Impacts,
            Self::Hit | Self::Headshot | Self::Downed => Family::Hits,
            Self::Step | Self::Sprint | Self::Sneak | Self::Jump | Self::Land => Family::Moves,
            Self::Dash | Self::Rewind | Self::Return => Family::Abilities,
            Self::Throw | Self::Stick | Self::Burst | Self::Field => Family::Abilities,
        }
    }

    /// Volume à un mètre, de 0 à 1, et combien il compte quand trop de sons se
    /// bousculent.
    fn weight(self) -> (f32, i32) {
        match self {
            Self::Shot => (0.45, 5),
            Self::Launch | Self::Throw | Self::Dash => (0.5, 6),
            Self::Impact => (0.3, 1),
            Self::Hit | Self::Headshot => (0.4, 9),
            Self::Downed => (0.5, 10),
            Self::Reload => (0.3, 3),
            Self::Step | Self::Sprint => (0.12, 2),
            Self::Sneak => (0.04, 1),
            Self::Jump => (0.12, 2),
            Self::Land => (0.2, 3),
            Self::Rewind | Self::Return => (0.5, 7),
            Self::Field => (0.3, 7),
            // Ce qui peut tuer passe devant.
            Self::Stick | Self::Blast | Self::Burst => (1.0, 10),
        }
    }
}

/// Joue un son une fois.
#[derive(Message, Clone, Copy, Debug)]
pub struct Play {
    pub sound: Sound,
    /// `None` : le joueur l'entend au centre.
    pub at: Option<Vec3>,
    /// Fait par le joueur lui-même : le jeu a souvent un son pour lui, et un
    /// autre pour ceux qui l'entendent venir.
    pub own: bool,
}

/// Sons du héros joué, lus dans son paquet.
#[derive(Clone, Debug, Default)]
pub struct HeroSounds {
    pub file: SoundFile,
    /// Ogg Vorbis, par nom.
    pub recordings: HashMap<String, Arc<[u8]>>,
}

impl HeroSounds {
    /// Temps d'un pied à l'autre, en secondes, à l'allure de ses animations.
    pub fn every(&self, sound: Sound) -> Option<f32> {
        self.file.sounds.get(sound.role()?)?.every
    }
}

/// Le héros que l'on entend ; sans lui, des sons calculés.
#[derive(Resource, Clone, Default)]
pub struct Voice(pub Option<Arc<HeroSounds>>);

/// Où l'on écoute.
#[derive(Resource, Clone, Default)]
pub struct Ears {
    pub position: Vec3,
    pub forward: Vec3,
    pub world: Option<Arc<CollisionMesh>>,
}

/// Matériel d'écoute.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    /// Gauche et droite douces, aucune retouche.
    #[default]
    Studio,
    /// Son 3D : devant, derrière, dessus et dessous.
    Headphones,
    /// Gauche et droite bien séparées.
    Speakers,
}

/// Sons que l'on règle ensemble.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Family {
    /// Tirs et rechargements.
    Weapons,
    Abilities,
    /// Pas, sauts et réceptions.
    Moves,
    /// Ce que touchent les tirs, dans le décor.
    Impacts,
    /// Confirmation d'une touche.
    Hits,
}

/// Réglages du son.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Audio {
    /// De 0 à 1.
    pub volume: f32,
    /// Chaque famille ([`Family`]), de 0 à 1.
    pub weapons: f32,
    pub abilities: f32,
    pub moves: f32,
    pub impacts: f32,
    pub hits: f32,
    pub profile: Profile,
}

impl Audio {
    pub fn family(&self, family: Family) -> f32 {
        match family {
            Family::Weapons => self.weapons,
            Family::Abilities => self.abilities,
            Family::Moves => self.moves,
            Family::Impacts => self.impacts,
            Family::Hits => self.hits,
        }
    }

    pub fn family_mut(&mut self, family: Family) -> &mut f32 {
        match family {
            Family::Weapons => &mut self.weapons,
            Family::Abilities => &mut self.abilities,
            Family::Moves => &mut self.moves,
            Family::Impacts => &mut self.impacts,
            Family::Hits => &mut self.hits,
        }
    }
}

impl Default for Audio {
    fn default() -> Self {
        Self {
            volume: 0.6,
            weapons: 1.0,
            abilities: 1.0,
            moves: 1.0,
            impacts: 1.0,
            hits: 1.0,
            profile: Profile::default(),
        }
    }
}

pub struct AudioPlugin;

impl Plugin for AudioPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<Play>()
            .init_resource::<Ears>()
            .init_resource::<Voice>()
            .init_resource::<Audio>();
        #[cfg(not(target_arch = "wasm32"))]
        app.insert_resource(engine::stream())
            .add_plugins((engine::EnginePlugin, bevy_seedling::SeedlingPlugins));
    }
}

/// Le moteur sans carte son, pour les essais : l'appelant fournit la sortie.
#[cfg(not(target_arch = "wasm32"))]
pub struct SilentAudioPlugin;

#[cfg(not(target_arch = "wasm32"))]
impl Plugin for SilentAudioPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<Play>()
            .init_resource::<Ears>()
            .init_resource::<Voice>()
            .init_resource::<Audio>()
            .add_plugins((engine::EnginePlugin, bevy_seedling::SeedlingCorePlugin));
    }
}
