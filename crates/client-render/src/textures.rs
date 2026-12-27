// SPDX-License-Identifier: MIT
//! Tableaux de textures de couleur pour la passe des modèles.
//!
//! Chaque texture de la scène est rangée dans un tableau (`texture_2d_array`)
//! de sa catégorie : même format, même taille. Un tableau a autant de
//! mipmaps que le moins fourni de ses membres, et au plus
//! `max_texture_array_layers` couches (une catégorie trop peuplée est
//! découpée). La passe lie un tableau par lot de dessin, et chaque instance
//! donne sa couche.
//!
//! Ce chemin est commun à tous les backends (Vulkan, DX12, Metal, GL,
//! WebGPU). Si le GPU ne lit pas les formats BC, les textures sont
//! décompressées en RGBA8 au chargement.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use bevy::render::render_resource::{
    AddressMode, BindGroup, BindGroupEntry, BindGroupLayout, BindingResource, Extent3d, FilterMode,
    MipmapFilterMode, Origin3d, Sampler, SamplerDescriptor, TexelCopyBufferLayout,
    TexelCopyTextureInfo, TextureAspect, TextureDescriptor, TextureDimension, TextureFormat,
    TextureUsages, TextureView, TextureViewDescriptor, TextureViewDimension, WgpuFeatures,
};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use client_assets::texture::{Format, TextureData};
use client_shaders::model;

/// Catégorie d'un tableau : format, largeur, hauteur, mipmaps.
type Category = (Format, u32, u32, u32);
/// Texture rangée : adresse de l'original, données à téléverser.
type Member = (usize, Arc<TextureData>);

/// Où lire une texture : tableau et couche.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Slot {
    pub array: usize,
    pub layer: u32,
}

/// Tableaux téléversés pour un ensemble de textures.
pub(crate) struct TextureArrays {
    /// Adresses des `Arc` des textures rangées, triées : l'ensemble couvert.
    signature: Vec<usize>,
    /// Garde les `Arc` vivants : leur adresse sert de clé.
    sources: Vec<Arc<TextureData>>,
    slots: HashMap<usize, Slot>,
    /// Couche blanche, pour les parties sans texture.
    pub white: Slot,
    pub bind_groups: Vec<BindGroup>,
    /// Vue de chaque tableau, pour les groupes qui en lient plusieurs.
    pub views: Vec<TextureView>,
    /// Pour le journal : tableaux, couches, octets, décompression.
    pub summary: String,
}

/// Adresse d'une texture partagée.
pub(crate) fn key(texture: &Arc<TextureData>) -> usize {
    Arc::as_ptr(texture) as usize
}

/// Couches à demander pour un tableau de `count` textures carrées ou non.
///
/// Sous GL, wgpu devine le genre d'une texture d'après sa taille : une seule
/// couche en fait une texture 2D, et un multiple de 6 (carré) un cube ou un
/// tableau de cubes. Le shader lit un tableau dans tous les cas : une couche
/// de plus, vide, évite ces nombres.
pub(crate) fn array_layers(count: usize) -> u32 {
    let count = (count as u32).max(2);
    if count.is_multiple_of(6) {
        count + 1
    } else {
        count
    }
}

impl TextureArrays {
    pub fn slot(&self, texture: &Arc<TextureData>) -> Slot {
        self.slots.get(&key(texture)).copied().unwrap_or(self.white)
    }

    /// Vrai si `textures` (adresses triées) est exactement l'ensemble rangé.
    pub fn covers(&self, signature: &[usize]) -> bool {
        self.signature == signature
    }

    /// Vrai si cette texture (adresse) est rangée.
    pub fn holds(&self, address: usize) -> bool {
        self.signature.binary_search(&address).is_ok()
    }

    /// Ajoute les tableaux de `more` à la suite : les places déjà données
    /// restent valables.
    pub fn extend(&mut self, more: Self) {
        let first = self.bind_groups.len();
        self.slots.extend(more.slots.into_iter().map(|(key, slot)| {
            let array = first + slot.array;
            (key, Slot { array, ..slot })
        }));
        self.bind_groups.extend(more.bind_groups);
        self.views.extend(more.views);
        self.sources.extend(more.sources);
        self.signature.extend(more.signature);
        self.signature.sort_unstable();
    }

    /// Range `textures` (sans doublons) dans des tableaux et les téléverse.
    pub fn build(
        device: &RenderDevice,
        queue: &RenderQueue,
        layout: &BindGroupLayout,
        sampler: &Sampler,
        textures: Vec<Arc<TextureData>>,
    ) -> Self {
        let compressed = device
            .features()
            .contains(WgpuFeatures::TEXTURE_COMPRESSION_BC);
        let max_layers = device.limits().max_texture_array_layers.max(1) as usize;

        // Catégories : (format, largeur, hauteur) → textures.
        let mut categories: BTreeMap<Category, Vec<Member>> = BTreeMap::new();
        let (mut decompressed, mut completed) = (0, 0);
        for texture in &textures {
            let usable = if !texture.has_mip_chain() {
                // Sans mipmaps, la texture scintillerait de loin : on
                // complète la chaîne (en RGBA8).
                completed += 1;
                Arc::new(texture.with_mip_chain())
            } else if texture.format.is_compressed() && !compressed {
                decompressed += 1;
                Arc::new(texture.decompressed())
            } else {
                texture.clone()
            };
            // Le nombre de mipmaps fait partie de la catégorie : une texture
            // qui en a moins ne doit pas en priver les autres.
            categories
                .entry((usable.format, usable.width, usable.height, usable.mips))
                .or_default()
                .push((key(texture), usable));
        }
        let white = Arc::new(TextureData {
            format: Format::Rgba8Srgb,
            width: 4,
            height: 4,
            mips: 1,
            data: vec![255; 4 * 4 * 4],
        });
        categories
            .entry((white.format, white.width, white.height, white.mips))
            .or_default()
            .push((key(&white), white.clone()));

        let mut slots = HashMap::new();
        let mut bind_groups = Vec::new();
        let mut views = Vec::new();
        let mut bytes = 0usize;
        for ((format, width, height, mips), members) in categories {
            for chunk in members.chunks(max_layers) {
                let array = bind_groups.len();
                let texture = device.create_texture(&TextureDescriptor {
                    label: Some("model_base_colors"),
                    size: Extent3d {
                        width,
                        height,
                        depth_or_array_layers: array_layers(chunk.len()),
                    },
                    mip_level_count: mips,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: gpu_format(format),
                    usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                for (layer, (address, data)) in chunk.iter().enumerate() {
                    for level in 0..mips {
                        let (w, h) = data.level_extent(level);
                        let level_bytes = data.level(level);
                        bytes += level_bytes.len();
                        let (row_bytes, rows, extent) = match format.block_bytes() {
                            Some(block) => (
                                w.div_ceil(4) * block as u32,
                                h.div_ceil(4),
                                (w.div_ceil(4) * 4, h.div_ceil(4) * 4),
                            ),
                            None => (w * 4, h, (w, h)),
                        };
                        queue.write_texture(
                            TexelCopyTextureInfo {
                                texture: &texture,
                                mip_level: level,
                                origin: Origin3d {
                                    x: 0,
                                    y: 0,
                                    z: layer as u32,
                                },
                                aspect: TextureAspect::All,
                            },
                            level_bytes,
                            TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(row_bytes),
                                rows_per_image: Some(rows),
                            },
                            Extent3d {
                                width: extent.0,
                                height: extent.1,
                                depth_or_array_layers: 1,
                            },
                        );
                    }
                    slots.insert(
                        *address,
                        Slot {
                            array,
                            layer: layer as u32,
                        },
                    );
                }
                let view = texture.create_view(&TextureViewDescriptor {
                    dimension: Some(TextureViewDimension::D2Array),
                    ..Default::default()
                });
                bind_groups.push(device.create_bind_group(
                    "model_base_colors",
                    layout,
                    &[
                        BindGroupEntry {
                            binding: model::base_colors::BINDING,
                            resource: BindingResource::TextureView(&view),
                        },
                        BindGroupEntry {
                            binding: model::base_color_sampler::BINDING,
                            resource: BindingResource::Sampler(sampler),
                        },
                    ],
                ));
                views.push(view);
            }
        }
        let white_slot = slots[&key(&white)];
        let mut signature: Vec<usize> = textures.iter().map(key).collect();
        signature.sort_unstable();
        let summary = format!(
            "{} texture(s) de couleur en {} tableau(x), {:.1} Mio{}",
            textures.len(),
            bind_groups.len(),
            bytes as f64 / (1024.0 * 1024.0),
            [
                (completed > 0).then(|| format!(", {completed} complétée(s) en mipmaps (RGBA8)")),
                (decompressed > 0)
                    .then(|| format!(", {decompressed} décompressée(s) (GPU sans formats BC)")),
            ]
            .into_iter()
            .flatten()
            .collect::<String>()
        );
        let mut sources = textures;
        sources.push(white);
        Self {
            signature,
            sources,
            slots,
            white: white_slot,
            bind_groups,
            views,
            summary,
        }
    }
}

/// Échantillonneur des textures de couleur : filtrage trilinéaire et
/// anisotrope, répétition (les cartes répètent leurs textures).
pub(crate) fn sampler(device: &RenderDevice) -> Sampler {
    device.create_sampler(&SamplerDescriptor {
        label: Some("model_base_colors"),
        address_mode_u: AddressMode::Repeat,
        address_mode_v: AddressMode::Repeat,
        address_mode_w: AddressMode::ClampToEdge,
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        mipmap_filter: MipmapFilterMode::Linear,
        anisotropy_clamp: 8,
        ..Default::default()
    })
}

fn gpu_format(format: Format) -> TextureFormat {
    match format {
        Format::Bc1 => TextureFormat::Bc1RgbaUnorm,
        Format::Bc1Srgb => TextureFormat::Bc1RgbaUnormSrgb,
        Format::Bc3 => TextureFormat::Bc3RgbaUnorm,
        Format::Bc3Srgb => TextureFormat::Bc3RgbaUnormSrgb,
        Format::Bc4 => TextureFormat::Bc4RUnorm,
        Format::Bc5 => TextureFormat::Bc5RgUnorm,
        Format::Bc7 => TextureFormat::Bc7RgbaUnorm,
        Format::Bc7Srgb => TextureFormat::Bc7RgbaUnormSrgb,
        Format::Rgba8 => TextureFormat::Rgba8Unorm,
        Format::Rgba8Srgb => TextureFormat::Rgba8UnormSrgb,
    }
}
