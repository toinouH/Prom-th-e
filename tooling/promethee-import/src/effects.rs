// SPDX-License-Identifier: MIT
//! Effets de tir d'un héros (`data/effects.toml`) : écrans de l'arme,
//! textures des balles et des explosions, projectile.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use client_assets::texture::{Format, TextureData};
use serde::Deserialize;

use crate::owmat::{self, Owmat};
use crate::ramp;

const DEFAULT: &str = include_str!("../data/effects.toml");
/// Dossier des textures d'effets dans le paquet.
const FOLDER: &str = "effects";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    screen: Roles,
    #[serde(default)]
    hero: Vec<Hero>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Roles {
    color: u32,
    fill: u32,
    frame: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hero {
    id: String,
    rocket: Option<String>,
    /// Écran → numéro de son matériau.
    #[serde(default)]
    screens: BTreeMap<String, String>,
    #[serde(default)]
    sprites: BTreeMap<String, Sprite>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sprite {
    texture: String,
    /// Rampe qui colore une image grise.
    ramp: Option<String>,
}

impl Table {
    pub fn builtin() -> Self {
        toml::from_str(DEFAULT).expect("table livrée valide")
    }

    /// Effets du héros dont `body` est le corps.
    pub fn hero(&self, body: &Path) -> Option<&Hero> {
        let id = body.file_stem()?.to_str()?;
        self.hero.iter().find(|hero| hero.id == id)
    }

    /// Fichiers DDS à mettre dans le paquet (chemin, contenu), et ce qui a
    /// manqué. `body` et `weapon` : les `.owmdl` du corps et de l'arme.
    pub fn textures(
        &self,
        hero: &Hero,
        body: &Path,
        weapon: Option<&Path>,
    ) -> (Vec<(String, Vec<u8>)>, Vec<String>) {
        let (mut files, mut problems) = (Vec::new(), Vec::new());
        let folders = texture_folders(body);
        for (name, sprite) in &hero.sprites {
            match sprite.build(&folders) {
                Ok(bytes) => files.push((format!("{FOLDER}/{name}.dds"), bytes)),
                Err(error) => problems.push(format!("effet {name} : {error}")),
            }
        }
        for (name, material) in &hero.screens {
            let Some(folder) = weapon.and_then(Path::parent) else {
                continue;
            };
            let path = folder.join(format!("Materials/{material}.owmat"));
            match self.screen.build(&path) {
                Ok([full, empty]) => {
                    files.push((format!("{FOLDER}/{name}_full.dds"), full));
                    files.push((format!("{FOLDER}/{name}_empty.dds"), empty));
                }
                Err(error) => problems.push(format!("écran {name} : {error}")),
            }
        }
        (files, problems)
    }
}

impl Hero {
    /// `.owmdl` du projectile, s'il a été exporté.
    pub fn rocket(&self, body: &Path) -> Option<PathBuf> {
        let id = self.rocket.as_ref()?;
        let path = body
            .ancestors()
            .nth(2)?
            .join(format!("{id}.00C/{id}.owmdl"));
        path.is_file().then_some(path)
    }

    /// Écran dont `material` (chemin d'un `.owmat`) est le matériau.
    pub fn screen(&self, material: &str) -> Option<&str> {
        let id = Path::new(material).file_stem()?.to_str()?;
        let found = self.screens.iter().find(|(_, number)| *number == id);
        found.map(|(name, _)| name.as_str())
    }
}

/// Dossiers `Textures` de tous les modèles exportés avec `body`.
fn texture_folders(body: &Path) -> Vec<PathBuf> {
    let models = body
        .ancestors()
        .nth(2)
        .and_then(|root| root.read_dir().ok());
    let mut folders: Vec<PathBuf> = models
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path().join("Textures")))
        .filter(|path| path.is_dir())
        .collect();
    folders.sort();
    folders
}

impl Sprite {
    fn build(&self, folders: &[PathBuf]) -> Result<Vec<u8>, String> {
        let read = |id: &str| {
            let paths = folders
                .iter()
                .map(|folder| folder.join(format!("{id}.dds")));
            let path = { paths }.find(|path| path.is_file());
            let path = path.ok_or_else(|| format!("texture {id} absente"))?;
            std::fs::read(path).map_err(|e| e.to_string())
        };
        let texture = read(&self.texture)?;
        let Some(ramp) = &self.ramp else {
            TextureData::from_dds(&texture).map_err(|e| e.to_string())?;
            return Ok(texture);
        };
        Ok(colored(&Pixels::read(&texture)?, &read(ramp)?)?.to_dds())
    }
}

/// Image grise colorée par une rampe. Celles des effets rangent l'opacité dans
/// le premier nombre, puis la couleur : du bleu profond au cyan pâle pour
/// Tracer, quand on les lit ainsi.
fn colored(gray: &Pixels, ramp: &[u8]) -> Result<Pixels, String> {
    let colors: Option<Vec<[f32; 4]>> = (0..=255u8)
        .map(|light| ramp::texel(ramp, f32::from(light) / 255.0))
        .collect();
    let colors = colors.ok_or("rampe illisible")?;
    Ok(gray.map(|_, _, [light, ..]| {
        let [_, color @ ..] = colors[usize::from(light)];
        let share = f32::from(light) / 255.0;
        let part = |c: f32| ((c * share).clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0).round() as u8;
        let [r, g, b] = color.map(part);
        [r, g, b, light]
    }))
}

impl Roles {
    /// L'écran plein, puis vide.
    fn build(&self, path: &Path) -> Result<[Vec<u8>; 2], String> {
        let data = std::fs::read(path).map_err(|e| format!("{} : {e}", path.display()))?;
        let Owmat::Material(material) = owmat::read(&data).map_err(|e| e.to_string())? else {
            return Err("pas un matériau".to_owned());
        };
        let folder = path.parent().unwrap_or(Path::new("."));
        let read = |role: u32| {
            let texture = material.textures.iter().find(|(_, r)| *r == role);
            let (texture, _) = texture.ok_or_else(|| format!("rôle {role} absent"))?;
            let bytes =
                std::fs::read(folder.join(texture)).map_err(|e| format!("{texture} : {e}"))?;
            Pixels::read(&bytes)
        };
        let (color, fill, frame) = (read(self.color)?, read(self.fill)?, read(self.frame)?);
        let lit = |content: bool| {
            fill.map(|u, v, [fill, ..]| {
                let fill = if content { u16::from(fill) } else { 0 };
                let light = (fill + u16::from(frame.at(u, v)[0])).min(255);
                let [r, g, b, _] = color.at(u, v);
                // Les masques sont des lumières : le produit se fait en linéaire.
                let light = (f32::from(light) / 255.0).powf(1.0 / 2.2);
                let part = |c: u8| (f32::from(c) * light).round() as u8;
                [part(r), part(g), part(b), 255]
            })
        };
        Ok([lit(true).to_dds(), lit(false).to_dds()])
    }
}

/// Image RGBA décompressée.
pub(crate) struct Pixels {
    width: u32,
    height: u32,
    data: Vec<[u8; 4]>,
}

impl Pixels {
    pub(crate) fn read(dds: &[u8]) -> Result<Self, String> {
        if let Some(gray) = Self::gray(dds) {
            return Ok(gray);
        }
        let texture = TextureData::from_dds(dds).map_err(|e| e.to_string())?;
        let pixels = texture.decompressed();
        let (data, _) = pixels.level(0).as_chunks::<4>();
        Ok(Self {
            width: pixels.width,
            height: pixels.height,
            data: data.to_vec(),
        })
    }

    /// Image d'un seul octet par pixel (DXGI 61), que le jeu garde pour ses
    /// masques et que le client ne lit pas.
    fn gray(dds: &[u8]) -> Option<Self> {
        let number = |at: usize| {
            let bytes = dds.get(at..at + 4)?.try_into().ok()?;
            Some(u32::from_le_bytes(bytes))
        };
        if dds.get(84..88)? != b"DX10" || number(128)? != 61 {
            return None;
        }
        let (height, width) = (number(12)?, number(16)?);
        let size = (width as usize).checked_mul(height as usize)?;
        let pixels = dds.get(148..148 + size).filter(|p| !p.is_empty())?;
        Some(Self {
            width,
            height,
            data: pixels.iter().map(|light| [*light, 0, 0, 255]).collect(),
        })
    }

    /// Un seul nombre par pixel, seul dans le rouge ou recopié partout.
    pub(crate) fn single(&self) -> bool {
        let one = |[r, g, b, _]: &[u8; 4]| (*g == 0 && *b == 0) || (r == g && g == b);
        self.data.iter().all(one)
    }

    /// Partout la même luminosité.
    pub(crate) fn uniform(&self) -> bool {
        self.data.iter().all(|pixel| pixel[0] == self.data[0][0])
    }

    /// Pixel le plus proche ; `u` et `v` de 0 à 1.
    pub(crate) fn at(&self, u: f32, v: f32) -> [u8; 4] {
        let index = |part: f32, size: u32| ((part * size as f32) as u32).min(size - 1);
        let (x, y) = (index(u, self.width), index(v, self.height));
        self.data[(y * self.width + x) as usize]
    }

    /// Image peinte : `color` reçoit le centre de chaque pixel, de 0 à 1.
    pub(crate) fn draw(width: u32, height: u32, color: impl Fn(f32, f32) -> [u8; 4]) -> Self {
        let part = |at: u32, size: u32| (at as f32 + 0.5) / size as f32;
        let pixels = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        Self {
            width,
            height,
            data: pixels
                .map(|(x, y)| color(part(x, width), part(y, height)))
                .collect(),
        }
    }

    fn map(&self, value: impl Fn(f32, f32, [u8; 4]) -> [u8; 4]) -> Self {
        let place = |index: usize| {
            let (x, y) = (index as u32 % self.width, index as u32 / self.width);
            let part = |at: u32, size: u32| (at as f32 + 0.5) / size as f32;
            (part(x, self.width), part(y, self.height))
        };
        let pixels = self.data.iter().enumerate();
        Self {
            width: self.width,
            height: self.height,
            data: pixels
                .map(|(index, pixel)| {
                    let (u, v) = place(index);
                    value(u, v, *pixel)
                })
                .collect(),
        }
    }

    /// Niveau suivant, deux fois plus petit.
    fn half(&self) -> Self {
        let (width, height) = ((self.width / 2).max(1), (self.height / 2).max(1));
        let pixel = |x: u32, y: u32| {
            let near = |at: u32, size: u32| at.min(size - 1);
            let corners = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(i, j)| {
                let (x, y) = (near(x * 2 + i, self.width), near(y * 2 + j, self.height));
                self.data[(y * self.width + x) as usize]
            });
            std::array::from_fn(|c| {
                (corners.iter().map(|p| u32::from(p[c])).sum::<u32>() / 4) as u8
            })
        };
        let rows = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        Self {
            width,
            height,
            data: rows.map(|(x, y)| pixel(x, y)).collect(),
        }
    }

    /// DDS RGBA8 sRGB, avec tous ses niveaux.
    pub(crate) fn to_dds(&self) -> Vec<u8> {
        let mut levels = self.data.concat();
        let (mut mips, mut level) = (1, None::<Self>);
        loop {
            let from = level.as_ref().unwrap_or(self);
            if from.width == 1 && from.height == 1 {
                break;
            }
            let next = from.half();
            levels.extend(next.data.concat());
            mips += 1;
            level = Some(next);
        }
        TextureData {
            format: Format::Rgba8Srgb,
            width: self.width,
            height: self.height,
            mips,
            data: levels,
        }
        .to_dds()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_builtin_table_is_valid() {
        let table = Table::builtin();
        let body = Path::new("Models/000000001137.00C/000000001137.owmdl");
        let hero = table.hero(body).expect("Soldat 76");
        assert_eq!(hero.screen("Materials/00000000142F.owmat"), Some("ammo"));
        assert_eq!(hero.screen("Materials/000000000F7D.owmat"), None);
    }

    #[test]
    fn colored_images_round_trip_with_all_their_levels() {
        let pixels = Pixels {
            width: 4,
            height: 2,
            data: (0..8).map(|i| [i * 30, 0, 0, 255]).collect(),
        };
        let blue = pixels.map(|_, _, [r, ..]| [0, 0, r, 255]);
        let texture = TextureData::from_dds(&blue.to_dds()).unwrap();
        assert_eq!((texture.width, texture.height, texture.mips), (4, 2, 3));
        assert_eq!(texture.format, Format::Rgba8Srgb);
        assert_eq!(&texture.level(0)[28..32], [0, 0, 210, 255]);
        assert_eq!(texture.level(2).len(), 4);
    }
}
