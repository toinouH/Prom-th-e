// SPDX-License-Identifier: MIT
//! Conversion des exports de DataTool (OWLib) en paquets Prométhée.
//!
//! Chaîne : CASC -> DataTool (chez le joueur) -> `promethee-import` ->
//! `promethee-pack` -> `resources/`. L'outil ne lit que les fichiers que le
//! joueur a lui-même exportés : il ne contient ni code CASC, ni
//! déchiffrement, ni clés. Formats décrits dans `FORMATS.md`.

pub mod abilities;
pub mod animations;
pub mod effects;
pub mod fx;
pub mod motion;
pub mod moves;
pub mod owanimclip;
pub mod owentity;
pub mod owmap;
pub mod owmat;
pub mod owmdl;
pub mod ramp;
pub mod range;
mod reader;
pub mod recognize;
pub mod sounds;
pub mod to_gltf;
pub mod volumes;
pub mod wwise;

pub use reader::ReadError;
