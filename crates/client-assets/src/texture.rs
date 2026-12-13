// SPDX-License-Identifier: MIT
//! Textures DDS telles qu'exportées par DataTool (`--convert-textures-type=dds`)
//! et embarquées dans les paquets (glTF, extension `MSFT_texture_dds`).
//!
//! On garde les données dans le format compressé du GPU (BC1, BC3, BC4, BC5,
//! BC7), avec leurs mipmaps : elles sont envoyées telles quelles à la carte
//! graphique. Si le GPU ne lit pas ces formats, [`TextureData::decompressed`]
//! produit une version RGBA8 équivalente.
//!
//! Le conteneur DDS est un format public de Microsoft : en-tête de 128 octets
//! (`"DDS "` puis `DDS_HEADER`), suivi pour les formats modernes d'un en-tête
//! `DDS_HEADER_DXT10` de 20 octets qui donne le format DXGI.

/// Type MIME des images DDS dans un glTF (extension `MSFT_texture_dds`).
pub const DDS_MIME: &str = "image/vnd-ms.dds";

/// Côté maximal accepté (garde-fou contre un fichier corrompu).
pub const MAX_SIZE: u32 = 16_384;

/// Seuil de découpe des textures à masque d'opacité (décalques) : alpha
/// en dessous, le pixel n'est pas dessiné. Les mipmaps conservent la part
/// des texels au-dessus.
pub const CUTOUT_ALPHA: f32 = 0.5;

/// Formats de texture pris en charge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Format {
    Bc1,
    Bc1Srgb,
    Bc3,
    Bc3Srgb,
    Bc4,
    Bc5,
    Bc7,
    Bc7Srgb,
    Rgba8,
    Rgba8Srgb,
}

impl Format {
    /// Octets par bloc de 4×4 pixels, ou `None` pour un format non compressé.
    pub fn block_bytes(self) -> Option<usize> {
        match self {
            Self::Bc1 | Self::Bc1Srgb | Self::Bc4 => Some(8),
            Self::Bc3 | Self::Bc3Srgb | Self::Bc5 | Self::Bc7 | Self::Bc7Srgb => Some(16),
            Self::Rgba8 | Self::Rgba8Srgb => None,
        }
    }

    pub fn is_srgb(self) -> bool {
        matches!(
            self,
            Self::Bc1Srgb | Self::Bc3Srgb | Self::Bc7Srgb | Self::Rgba8Srgb
        )
    }

    pub fn is_compressed(self) -> bool {
        self.block_bytes().is_some()
    }

    /// Taille en octets d'un niveau de `width` × `height` pixels.
    pub fn level_size(self, width: u32, height: u32) -> usize {
        let (w, h) = (width.max(1) as usize, height.max(1) as usize);
        match self.block_bytes() {
            Some(block) => w.div_ceil(4) * h.div_ceil(4) * block,
            None => w * h * 4,
        }
    }

    /// Format DXGI (en-tête DX10).
    fn from_dxgi(value: u32) -> Option<Self> {
        Some(match value {
            71 => Self::Bc1,
            72 => Self::Bc1Srgb,
            77 => Self::Bc3,
            78 => Self::Bc3Srgb,
            80 => Self::Bc4,
            83 => Self::Bc5,
            98 => Self::Bc7,
            99 => Self::Bc7Srgb,
            28 => Self::Rgba8,
            29 => Self::Rgba8Srgb,
            _ => return None,
        })
    }

    /// Ancien en-tête : code FourCC.
    fn from_fourcc(code: &[u8]) -> Option<Self> {
        Some(match code {
            b"DXT1" => Self::Bc1,
            b"DXT5" => Self::Bc3,
            b"ATI1" | b"BC4U" => Self::Bc4,
            b"ATI2" | b"BC5U" => Self::Bc5,
            _ => return None,
        })
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum TextureError {
    #[error("pas un fichier DDS")]
    NotDds,
    #[error("en-tête DDS tronqué")]
    Truncated,
    #[error("format DDS non pris en charge ({0})")]
    Unsupported(String),
    #[error("dimensions invalides : {0}×{1}")]
    Size(u32, u32),
    #[error("données tronquées : {needed} octets attendus, {found} présents")]
    Data { needed: usize, found: usize },
}

/// Texture 2D avec ses mipmaps, dans son format d'origine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextureData {
    pub format: Format,
    pub width: u32,
    pub height: u32,
    /// Niveaux de mipmap présents dans `data` (au moins 1).
    pub mips: u32,
    /// Niveaux à la suite, du plus grand au plus petit.
    pub data: Vec<u8>,
}

impl TextureData {
    /// Lit un DDS : seule la première couche (texture 2D) est gardée.
    pub fn from_dds(bytes: &[u8]) -> Result<Self, TextureError> {
        if bytes.len() < 4 || &bytes[..4] != b"DDS " {
            return Err(TextureError::NotDds);
        }
        if bytes.len() < 128 {
            return Err(TextureError::Truncated);
        }
        let u32_at = |offset: usize| {
            u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("4 octets"))
        };
        let height = u32_at(12);
        let width = u32_at(16);
        let mips = u32_at(28).max(1);
        let fourcc = &bytes[84..88];
        let (format, offset) = if fourcc == b"DX10" {
            if bytes.len() < 148 {
                return Err(TextureError::Truncated);
            }
            let dxgi = u32_at(128);
            let format = Format::from_dxgi(dxgi)
                .ok_or_else(|| TextureError::Unsupported(format!("DXGI {dxgi}")))?;
            (format, 148)
        } else {
            let format = Format::from_fourcc(fourcc).ok_or_else(|| {
                TextureError::Unsupported(format!("FourCC {:?}", String::from_utf8_lossy(fourcc)))
            })?;
            (format, 128)
        };
        if width == 0 || height == 0 || width > MAX_SIZE || height > MAX_SIZE {
            return Err(TextureError::Size(width, height));
        }
        // Une chaîne complète va jusqu'à 1×1 ; on ignore d'éventuels niveaux en trop.
        let full_chain = 32 - width.max(height).leading_zeros();
        let mips = mips.min(full_chain);
        let needed: usize = (0..mips)
            .map(|level| format.level_size(width >> level, height >> level))
            .sum();
        let found = bytes.len() - offset;
        if found < needed {
            return Err(TextureError::Data { needed, found });
        }
        Ok(Self {
            format,
            width,
            height,
            mips,
            data: bytes[offset..offset + needed].to_vec(),
        })
    }

    /// Dimensions du niveau `level`.
    pub fn level_extent(&self, level: u32) -> (u32, u32) {
        ((self.width >> level).max(1), (self.height >> level).max(1))
    }

    /// Octets du niveau `level`.
    pub fn level(&self, level: u32) -> &[u8] {
        let (start, end) = self.level_range(level);
        &self.data[start..end]
    }

    /// Octets du niveau `level` dans `data` (début, fin).
    fn level_range(&self, level: u32) -> (usize, usize) {
        let start: usize = (0..level)
            .map(|l| {
                let (w, h) = self.level_extent(l);
                self.format.level_size(w, h)
            })
            .sum();
        let (w, h) = self.level_extent(level);
        (start, start + self.format.level_size(w, h))
    }
    /// Luminance moyenne (0–255) de la texture, lue sur son plus petit
    /// niveau de mipmap (ou sur le niveau 0 sans chaîne).
    pub fn mean_luminance(&self) -> f32 {
        let pixels = self.decompressed();
        let level = pixels.level(pixels.mips.saturating_sub(1));
        let count = (level.len() / 4).max(1) as f32;
        level
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| 0.2126 * f32::from(p[0]) + 0.7152 * f32::from(p[1]) + 0.0722 * f32::from(p[2]))
            .sum::<f32>()
            / count
    }

    /// Même texture en RGBA8 (sRGB si l'original l'était), pour un GPU sans
    /// formats BC. BC4 et BC5 donnent du gris et du rouge-vert.
    pub fn decompressed(&self) -> Self {
        if !self.format.is_compressed() {
            return self.clone();
        }
        let mut data = Vec::new();
        for level in 0..self.mips {
            let (w, h) = self.level_extent(level);
            data.extend(decompress_level(self.format, self.level(level), w, h));
        }
        Self {
            format: if self.format.is_srgb() {
                Format::Rgba8Srgb
            } else {
                Format::Rgba8
            },
            width: self.width,
            height: self.height,
            mips: self.mips,
            data,
        }
    }

    /// Vrai si la chaîne de mipmaps descend jusqu'à 4 pixels de côté au
    /// plus (la plupart des DDS du jeu s'arrêtent au bloc de 4 × 4).
    pub fn has_mip_chain(&self) -> bool {
        let (w, h) = self.level_extent(self.mips - 1);
        w.max(h) <= 4
    }

    /// Même texture avec une chaîne de mipmaps complète : décompressée en
    /// RGBA8 si besoin, niveaux manquants calculés par moyenne 2 × 2.
    /// Sans mipmaps, une texture vue de loin ou en biais scintille (chaque
    /// pixel de l'écran tombe sur un texel au hasard).
    pub fn with_mip_chain(&self) -> Self {
        if self.has_mip_chain() {
            return self.clone();
        }
        let base = self.decompressed();
        rgba8_with_mips(base.format, base.width, base.height, base.level(0).to_vec())
    }

    /// Même texture en RGBA8 à la taille `width` × `height` (filtrage
    /// bilinéaire du niveau 0), avec une chaîne de mipmaps complète.
    pub fn resized_rgba8(&self, width: u32, height: u32) -> Self {
        let base = self.decompressed();
        let (sw, sh) = (base.width, base.height);
        let source = base.level(0);
        if (sw, sh) == (width, height) {
            return rgba8_with_mips(base.format, width, height, source.to_vec());
        }
        let texel = |x: i64, y: i64, c: usize| -> f32 {
            let x = x.clamp(0, i64::from(sw) - 1) as usize;
            let y = y.clamp(0, i64::from(sh) - 1) as usize;
            f32::from(source[(y * sw as usize + x) * 4 + c])
        };
        let mut level = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            let fy = (y as f32 + 0.5) * sh as f32 / height as f32 - 0.5;
            let (y0, ty) = (fy.floor() as i64, fy - fy.floor());
            for x in 0..width {
                let fx = (x as f32 + 0.5) * sw as f32 / width as f32 - 0.5;
                let (x0, tx) = (fx.floor() as i64, fx - fx.floor());
                for c in 0..4 {
                    let top = texel(x0, y0, c) * (1.0 - tx) + texel(x0 + 1, y0, c) * tx;
                    let bottom = texel(x0, y0 + 1, c) * (1.0 - tx) + texel(x0 + 1, y0 + 1, c) * tx;
                    level.push((top * (1.0 - ty) + bottom * ty).round() as u8);
                }
            }
        }
        rgba8_with_mips(base.format, width, height, level)
    }

    /// Les deux couches d'un matériau mêlé, rendues compatibles : même
    /// format, même taille, mêmes mipmaps, pour être lues dans le même
    /// tableau. Inchangées si elles le sont déjà ; sinon en RGBA8 à la plus
    /// grande des deux tailles.
    pub fn layer_pair(first: &Self, second: &Self) -> (Self, Self) {
        let same = (first.format, first.width, first.height, first.mips)
            == (second.format, second.width, second.height, second.mips);
        if same && first.has_mip_chain() {
            return (first.clone(), second.clone());
        }
        let (width, height) = (
            first.width.max(second.width),
            first.height.max(second.height),
        );
        (
            first.resized_rgba8(width, height),
            second.resized_rgba8(width, height),
        )
    }

    /// Texture de couleur dont l'alpha vient du canal `channel` de `mask`
    /// (masque d'opacité : décalques, autocollants), en RGBA8 avec une
    /// chaîne de mipmaps complète. `None` si les tailles diffèrent.
    pub fn with_opacity(&self, mask: &Self, channel: u8) -> Option<Self> {
        let channel = usize::from(channel.min(3));
        if (self.width, self.height) != (mask.width, mask.height) {
            return None;
        }
        let colour = self.decompressed();
        let alpha = mask.decompressed();
        let mut level = colour.level(0).to_vec();
        for (pixel, a) in level
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(alpha.level(0).as_chunks::<4>().0)
        {
            pixel[3] = a[channel];
        }
        let mut texture = rgba8_with_mips(colour.format, colour.width, colour.height, level);
        texture.keep_thin_alpha();
        Some(texture)
    }

    /// Mipmaps d'une texture RGBA8 découpée au seuil [`CUTOUT_ALPHA`] :
    /// alpha moyen des quatre texels du niveau au-dessus, puis mis à
    /// l'échelle pour que la part des texels gardés reste celle du niveau 0
    /// (méthode d'Ignacio Castaño) ; couleur moyenne des seuls texels
    /// visibles (le fond masqué la ternirait). Un trait fin ne disparaît
    /// donc pas au loin, et une tache aux bords doux ne grossit pas. Le
    /// maximum de l'alpha, essayé avant, épaississait les traits en biais ;
    /// un relèvement par niveau au rendu faisait grossir les taches.
    pub fn keep_thin_alpha(&mut self) {
        if self.format.block_bytes().is_some() {
            return;
        }
        let threshold = (CUTOUT_ALPHA * 255.0).round() as u8;
        let (w0, h0) = self.level_extent(0);
        let level0 = &self.data[self.level_range(0).0..][..(w0 * h0 * 4) as usize];
        let kept = level0
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] >= threshold)
            .count();
        let coverage = kept as f64 / f64::from(w0 * h0);
        // Alphas moyennés avant mise à l'échelle : base du niveau suivant.
        let mut raw: Vec<u8> = level0.as_chunks::<4>().0.iter().map(|p| p[3]).collect();
        for level in 1..self.mips {
            let (pw, ph) = self.level_extent(level - 1);
            let (w, h) = self.level_extent(level);
            let mut next = Vec::with_capacity((w * h) as usize);
            for y in 0..h {
                for x in 0..w {
                    let mut total = 0u32;
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        let sx = (x * 2 + dx).min(pw - 1);
                        let sy = (y * 2 + dy).min(ph - 1);
                        total += u32::from(raw[(sy * pw + sx) as usize]);
                    }
                    next.push((total / 4) as u8);
                }
            }
            raw = next;
            self.average_visible_colour(level);
            // Seuil qui garde la même part de texels qu'au niveau 0 : le
            // k-ième plus grand alpha, ramené à `threshold`.
            // Au moins un texel si le niveau 0 en garde : un détail fin ne
            // disparaît pas (les texels à égalité passent ensemble).
            let wanted = match (coverage * raw.len() as f64).round() as usize {
                0 if kept > 0 => 1,
                wanted => wanted,
            };
            let scale = if wanted == 0 {
                1.0
            } else {
                let mut sorted = raw.clone();
                sorted.sort_unstable_by(|a, b| b.cmp(a));
                // Les texels à égalité passent ensemble : entre ce seuil et
                // la valeur juste au-dessus, celui dont le compte est le
                // plus proche (au moins un texel).
                let at = sorted[wanted - 1];
                let count = |t: u8| sorted.iter().filter(|a| **a >= t).count();
                let higher = sorted.iter().rev().find(|a| **a > at).copied();
                let chosen = match higher {
                    Some(h) if count(h) > 0 && wanted.abs_diff(count(h)) < count(at) - wanted => h,
                    _ => at,
                };
                f32::from(threshold) / f32::from(chosen.max(1))
            };
            let (start, _) = self.level_range(level);
            for (i, a) in raw.iter().enumerate() {
                self.data[start + i * 4 + 3] = (f32::from(*a) * scale).round().min(255.0) as u8;
            }
        }
    }

    /// Couleur du niveau `level` : moyenne des seuls texels visibles des
    /// quatre texels du niveau au-dessus.
    fn average_visible_colour(&mut self, level: u32) {
        {
            let (pw, ph) = self.level_extent(level - 1);
            let (w, h) = self.level_extent(level);
            let (previous, _) = self.level_range(level - 1);
            let (start, _) = self.level_range(level);
            for y in 0..h {
                for x in 0..w {
                    let (mut sum, mut count) = ([0u32; 3], 0u32);
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        let sx = (x * 2 + dx).min(pw - 1);
                        let sy = (y * 2 + dy).min(ph - 1);
                        let at = previous + ((sy * pw + sx) * 4) as usize;
                        let texel = &self.data[at..at + 4];
                        if texel[3] > 0 {
                            for c in 0..3 {
                                sum[c] += u32::from(texel[c]);
                            }
                            count += 1;
                        }
                    }
                    let at = start + ((y * w + x) * 4) as usize;
                    for (c, total) in sum.iter().enumerate() {
                        if let Some(mean) = total.checked_div(count) {
                            self.data[at + c] = mean as u8;
                        }
                    }
                }
            }
        }
    }

    /// Texture réduite : les `drop` premiers niveaux sont retirés et au plus
    /// `mips` niveaux gardés (pour ranger des textures dans une même catégorie).
    pub fn trimmed(&self, drop: u32, mips: u32) -> Self {
        let drop = drop.min(self.mips - 1);
        let mips = mips.clamp(1, self.mips - drop);
        let mut data = Vec::new();
        for level in drop..drop + mips {
            data.extend_from_slice(self.level(level));
        }
        let (width, height) = self.level_extent(drop);
        Self {
            format: self.format,
            width,
            height,
            mips,
            data,
        }
    }
}

/// Texture RGBA8 (`format`) avec sa chaîne de mipmaps complète, calculée
/// par moyenne 2 × 2 depuis le niveau 0.
fn rgba8_with_mips(format: Format, width: u32, height: u32, level0: Vec<u8>) -> TextureData {
    let full = 32 - width.max(height).leading_zeros();
    let extent = |level: u32| ((width >> level).max(1), (height >> level).max(1));
    let mut data = level0.clone();
    let mut previous = level0;
    for level in 1..full {
        let (pw, ph) = extent(level - 1);
        let (w, h) = extent(level);
        let mut next = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                for channel in 0..4 {
                    let mut sum = 0u32;
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        let sx = (x * 2 + dx).min(pw - 1);
                        let sy = (y * 2 + dy).min(ph - 1);
                        sum += u32::from(previous[((sy * pw + sx) * 4 + channel) as usize]);
                    }
                    next.push((sum / 4) as u8);
                }
            }
        }
        data.extend_from_slice(&next);
        previous = next;
    }
    TextureData {
        format,
        width,
        height,
        mips: full,
        data,
    }
}

fn decompress_level(format: Format, data: &[u8], width: u32, height: u32) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let (bw, bh) = (w.div_ceil(4), h.div_ceil(4));
    let block = format.block_bytes().expect("format compressé");
    // Décompressé par blocs entiers, puis recadré.
    let pitch = bw * 4 * 4;
    let mut padded = vec![0u8; pitch * bh * 4];
    let mut two_channels = [0u8; 4 * 4 * 2];
    let mut one_channel = [0u8; 4 * 4];
    for by in 0..bh {
        for bx in 0..bw {
            let source = &data[(by * bw + bx) * block..][..block];
            let start = by * 4 * pitch + bx * 16;
            let target = &mut padded[start..];
            match format {
                Format::Bc1 | Format::Bc1Srgb => bcdec_rs::bc1(source, target, pitch),
                Format::Bc3 | Format::Bc3Srgb => bcdec_rs::bc3(source, target, pitch),
                Format::Bc7 | Format::Bc7Srgb => bcdec_rs::bc7(source, target, pitch),
                Format::Bc4 => {
                    bcdec_rs::bc4(source, &mut one_channel, 4, false);
                    for (i, value) in one_channel.iter().enumerate() {
                        let p = start + (i / 4) * pitch + (i % 4) * 4;
                        padded[p..p + 4].copy_from_slice(&[*value, *value, *value, 255]);
                    }
                }
                Format::Bc5 => {
                    bcdec_rs::bc5(source, &mut two_channels, 8, false);
                    for i in 0..16 {
                        let p = start + (i / 4) * pitch + (i % 4) * 4;
                        let rg = &two_channels[(i / 4) * 8 + (i % 4) * 2..][..2];
                        padded[p..p + 4].copy_from_slice(&[rg[0], rg[1], 0, 255]);
                    }
                }
                Format::Rgba8 | Format::Rgba8Srgb => unreachable!("non compressé"),
            }
        }
    }
    let mut out = Vec::with_capacity(w * h * 4);
    for row in 0..h {
        out.extend_from_slice(&padded[row * pitch..row * pitch + w * 4]);
    }
    out
}

/// Écriture de DDS minimaux, pour les tests (ici et dans les autres crates).
pub mod testing {
    use super::Format;

    /// Bloc BC1 d'une couleur unie (RGB 5:6:5).
    pub fn bc1_solid([r, g, b]: [u8; 3]) -> [u8; 8] {
        let color = (u16::from(r >> 3) << 11) | (u16::from(g >> 2) << 5) | u16::from(b >> 3);
        let [lo, hi] = color.to_le_bytes();
        // color0 == color1 : tous les indices 0 donnent la couleur 0.
        [lo, hi, lo, hi, 0, 0, 0, 0]
    }

    /// DDS (en-tête DX10) d'une couleur unie, chaîne de mipmaps complète.
    pub fn solid_dds(format: Format, size: u32, rgb: [u8; 3]) -> Vec<u8> {
        let dxgi: u32 = match format {
            Format::Bc1 => 71,
            Format::Bc1Srgb => 72,
            Format::Rgba8 => 28,
            Format::Rgba8Srgb => 29,
            other => panic!("format de test non géré : {other:?}"),
        };
        let mips = 32 - size.leading_zeros();
        let mut out = vec![0u8; 148];
        out[..4].copy_from_slice(b"DDS ");
        out[4..8].copy_from_slice(&124u32.to_le_bytes());
        out[12..16].copy_from_slice(&size.to_le_bytes());
        out[16..20].copy_from_slice(&size.to_le_bytes());
        out[28..32].copy_from_slice(&mips.to_le_bytes());
        out[84..88].copy_from_slice(b"DX10");
        out[128..132].copy_from_slice(&dxgi.to_le_bytes());
        out[132..136].copy_from_slice(&3u32.to_le_bytes()); // TEXTURE2D
        out[140..144].copy_from_slice(&1u32.to_le_bytes()); // une couche
        for level in 0..mips {
            let side = (size >> level).max(1) as usize;
            if format.is_compressed() {
                let blocks = side.div_ceil(4) * side.div_ceil(4);
                for _ in 0..blocks {
                    out.extend_from_slice(&bc1_solid(rgb));
                }
            } else {
                for _ in 0..side * side {
                    out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::testing::solid_dds;
    use super::*;

    #[test]
    fn reads_a_bc1_dds_with_its_mip_chain() {
        let dds = solid_dds(Format::Bc1Srgb, 16, [255, 0, 0]);
        let texture = TextureData::from_dds(&dds).unwrap();
        assert_eq!(texture.format, Format::Bc1Srgb);
        assert_eq!((texture.width, texture.height, texture.mips), (16, 16, 5));
        // 16² : 16 blocs, 8² : 4, 4² : 1, 2² : 1, 1² : 1.
        assert_eq!(texture.data.len(), (16 + 4 + 1 + 1 + 1) * 8);
        assert_eq!(texture.level(2).len(), 8);
        assert_eq!(texture.level_extent(4), (1, 1));
    }

    #[test]
    fn decompresses_bc1_to_the_same_colour() {
        let texture = TextureData::from_dds(&solid_dds(Format::Bc1Srgb, 8, [0, 0, 255])).unwrap();
        let rgba = texture.decompressed();
        assert_eq!(rgba.format, Format::Rgba8Srgb);
        assert_eq!(rgba.mips, texture.mips);
        assert_eq!(rgba.level(0).len(), 8 * 8 * 4);
        assert_eq!(&rgba.level(0)[..4], &[0, 0, 255, 255]);
        // Le niveau 2×2 (un bloc recadré) garde la couleur.
        assert_eq!(rgba.level(2), &[0, 0, 255, 255].repeat(4)[..]);
    }

    #[test]
    fn completes_a_texture_without_mipmaps() {
        let full = TextureData::from_dds(&solid_dds(Format::Bc1Srgb, 16, [0, 255, 0])).unwrap();
        assert!(full.has_mip_chain());
        let single = full.trimmed(0, 1);
        assert!(!single.has_mip_chain());
        let completed = single.with_mip_chain();
        assert_eq!(completed.format, Format::Rgba8Srgb);
        assert_eq!(completed.mips, 5);
        assert!(completed.has_mip_chain());
        assert_eq!(completed.level(4), &[0, 255, 0, 255]);
    }

    #[test]
    fn layer_pairs_share_a_category() {
        let small =
            TextureData::from_dds(&testing::solid_dds(Format::Rgba8Srgb, 4, [10, 20, 30])).unwrap();
        let big =
            TextureData::from_dds(&testing::solid_dds(Format::Rgba8Srgb, 16, [200, 200, 200]))
                .unwrap();
        let (a, b) = TextureData::layer_pair(&big, &small);
        assert_eq!(
            (a.format, a.width, a.height, a.mips),
            (b.format, b.width, b.height, b.mips)
        );
        assert_eq!((a.width, a.height), (16, 16));
        assert!(a.has_mip_chain() && b.has_mip_chain());
        assert_eq!(&b.level(0)[..3], &[10, 20, 30], "couleur unie conservée");
    }

    #[test]
    fn cutout_mipmaps_keep_the_visible_colour() {
        // Trait vertical d'un pixel sur 16 : sa couleur reste la sienne dans
        // les niveaux réduits (le fond masqué ne la ternit pas).
        let side = 16u32;
        let mut level = Vec::new();
        for _y in 0..side {
            for x in 0..side {
                level.extend_from_slice(&if x == 5 {
                    [255, 255, 0, 255]
                } else {
                    [0, 0, 0, 0]
                });
            }
        }
        let mut texture = rgba8_with_mips(Format::Rgba8Srgb, side, side, level);
        texture.keep_thin_alpha();
        for mip in 1..texture.mips {
            let strongest = texture
                .level(mip)
                .as_chunks::<4>()
                .0
                .iter()
                .max_by_key(|p| p[3])
                .unwrap();
            assert_eq!(
                &strongest[..3],
                &[255, 255, 0],
                "couleur ternie au niveau {mip}"
            );
            assert!(strongest[3] > 0, "trait perdu au niveau {mip}");
        }
    }

    /// Part des texels gardés par la découpe, niveau par niveau.
    fn coverages(texture: &TextureData) -> Vec<f64> {
        (0..texture.mips)
            .map(|mip| {
                let texels = texture.level(mip).as_chunks::<4>().0;
                let kept = texels.iter().filter(|p| p[3] >= 128).count();
                kept as f64 / texels.len() as f64
            })
            .collect()
    }

    #[test]
    fn cutout_mipmaps_keep_thin_lines_and_do_not_grow_soft_spots() {
        let side = 64u32;
        // Trait d'un pixel : sans mise à l'échelle, sa moyenne passe sous
        // le seuil dès le deuxième niveau et il disparaît au loin.
        let mut line = Vec::new();
        // Tache aux bords doux (alpha décroissant du centre) : sans
        // mise à l'échelle, sa couverture change avec le niveau.
        let mut spot = Vec::new();
        for y in 0..side {
            for x in 0..side {
                line.extend_from_slice(&[255, 255, 0, if x == 20 { 255 } else { 0 }]);
                let d = ((x as f32 - 31.5).powi(2) + (y as f32 - 31.5).powi(2)).sqrt();
                let a = (255.0 * (1.0 - d / 24.0)).clamp(0.0, 255.0) as u8;
                spot.extend_from_slice(&[255, 255, 255, a]);
            }
        }
        // Le trait reste continu à chaque niveau, une colonne de large (il
        // ne peut pas être plus fin qu'un texel).
        let mut texture = rgba8_with_mips(Format::Rgba8Srgb, side, side, line);
        texture.keep_thin_alpha();
        for mip in 0..texture.mips {
            let (w, h) = texture.level_extent(mip);
            let kept = texture
                .level(mip)
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[3] >= 128)
                .count();
            assert_eq!(kept as u32, h, "trait au niveau {mip} ({w}×{h})");
        }
        // La tache garde sa couverture : elle ne grossit pas au loin (sur
        // les niveaux d'au moins 16 × 16 : en dessous, une tache ronde ne
        // peut couvrir que quelques comptes de texels).
        let mut texture = rgba8_with_mips(Format::Rgba8Srgb, side, side, spot);
        texture.keep_thin_alpha();
        let c = coverages(&texture);
        for (mip, coverage) in c.iter().enumerate().take(3) {
            assert!(
                (coverage - c[0]).abs() <= c[0] * 0.15,
                "tache : couverture {coverage:.3} au niveau {mip}, {:.3} au niveau 0",
                c[0]
            );
        }
    }

    #[test]
    fn opacity_comes_from_the_mask() {
        let colour = TextureData::from_dds(&solid_dds(Format::Bc1Srgb, 8, [255, 0, 0])).unwrap();
        let mask = TextureData::from_dds(&solid_dds(Format::Rgba8, 8, [64, 0, 0])).unwrap();
        let combined = colour.with_opacity(&mask, 0).unwrap();
        assert_eq!(combined.format, Format::Rgba8Srgb);
        assert_eq!(combined.mips, 4);
        assert_eq!(&combined.level(0)[..4], &[255, 0, 0, 64]);
        assert_eq!(combined.level(3), &[255, 0, 0, 64]);
        let small = TextureData::from_dds(&solid_dds(Format::Rgba8, 4, [0, 0, 0])).unwrap();
        assert!(colour.with_opacity(&small, 0).is_none());
    }

    #[test]
    fn trimming_drops_the_largest_levels() {
        let texture = TextureData::from_dds(&solid_dds(Format::Rgba8, 8, [1, 2, 3])).unwrap();
        let trimmed = texture.trimmed(1, 2);
        assert_eq!((trimmed.width, trimmed.height, trimmed.mips), (4, 4, 2));
        assert_eq!(trimmed.data.len(), (16 + 4) * 4);
    }

    #[test]
    fn rejects_truncated_or_foreign_files() {
        assert_eq!(TextureData::from_dds(b"PNG...."), Err(TextureError::NotDds));
        let mut dds = solid_dds(Format::Bc1, 8, [0, 0, 0]);
        dds.truncate(160);
        assert!(matches!(
            TextureData::from_dds(&dds),
            Err(TextureError::Data { .. })
        ));
        let mut odd = solid_dds(Format::Bc1, 8, [0, 0, 0]);
        odd[128..132].copy_from_slice(&95u32.to_le_bytes()); // BC6H
        assert!(matches!(
            TextureData::from_dds(&odd),
            Err(TextureError::Unsupported(_))
        ));
    }
}
