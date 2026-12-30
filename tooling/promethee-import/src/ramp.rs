// SPDX-License-Identifier: MIT
//! Rampes de couleur : une ligne de texels RGBA16F, que le jeu lit selon la
//! luminosité d'une image grise.

/// Couleur d'une rampe DDS RGBA16F (DXGI 10), première ligne, lue à
/// l'abscisse `at` (0–1, texel le plus proche).
pub fn texel(dds: &[u8], at: f32) -> Option<[f32; 4]> {
    let u32_at = |offset: usize| -> Option<u32> {
        Some(u32::from_le_bytes(
            dds.get(offset..offset + 4)?.try_into().ok()?,
        ))
    };
    if dds.get(..4)? != b"DDS " || dds.get(84..88)? != b"DX10" || u32_at(128)? != 10 {
        return None;
    }
    let width = u32_at(16)? as usize;
    if width == 0 {
        return None;
    }
    let texel = ((at.clamp(0.0, 1.0) * (width - 1) as f32).round()) as usize;
    let start = 148 + texel * 8;
    let half = |i: usize| -> Option<f32> {
        let bits = u16::from_le_bytes(dds.get(start + i * 2..start + i * 2 + 2)?.try_into().ok()?);
        Some(f16_to_f32(bits))
    };
    Some([half(0)?, half(1)?, half(2)?, half(3)?])
}

/// Toutes les lignes d'une texture de demi-flottants, premier niveau : quatre
/// par texel (DXGI 10), deux (34) ou un (54). Ceux qui manquent valent zéro.
pub fn rows(dds: &[u8]) -> Option<Vec<Vec<[f32; 4]>>> {
    let u32_at = |offset: usize| -> Option<usize> {
        let bytes = dds.get(offset..offset + 4)?.try_into().ok()?;
        Some(u32::from_le_bytes(bytes) as usize)
    };
    if dds.get(..4)? != b"DDS " || dds.get(84..88)? != b"DX10" {
        return None;
    }
    let parts = match u32_at(128)? {
        10 => 4,
        34 => 2,
        54 => 1,
        _ => return None,
    };
    let (height, width) = (u32_at(12)?, u32_at(16)?);
    if !(1..=64).contains(&height) || !(1..=4096).contains(&width) {
        return None;
    }
    let (halves, _) = dds
        .get(148..148 + width * height * parts * 2)?
        .as_chunks::<2>();
    let half = |bytes: &[u8; 2]| f16_to_f32(u16::from_le_bytes(*bytes));
    let texel = |t: &[[u8; 2]]| std::array::from_fn(|i| t.get(i).map_or(0.0, half));
    let rows = halves.chunks(width * parts);
    Some(
        rows.map(|row| row.chunks(parts).map(texel).collect())
            .collect(),
    )
}

/// Demi-flottant IEEE 754 → f32.
fn f16_to_f32(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = i32::from((bits >> 10) & 0x1F);
    let fraction = f32::from(bits & 0x3FF);
    sign * match exponent {
        0 => fraction * 2f32.powi(-24),
        31 => f32::INFINITY,
        _ => (1.0 + fraction / 1024.0) * 2f32.powi(exponent - 15),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn texel_reads_rgba16f() {
        let mut dds = vec![0u8; 148];
        dds[..4].copy_from_slice(b"DDS ");
        dds[12..16].copy_from_slice(&1u32.to_le_bytes());
        dds[16..20].copy_from_slice(&2u32.to_le_bytes());
        dds[84..88].copy_from_slice(b"DX10");
        dds[128..132].copy_from_slice(&10u32.to_le_bytes());
        // Texel 0 : (1.75, 1.25, 0.5, 0) ; texel 1 : (0, 0, 2, 0).
        for bits in [0x3F00u16, 0x3D00, 0x3800, 0, 0, 0, 0x4000, 0] {
            dds.extend_from_slice(&bits.to_le_bytes());
        }
        assert_eq!(super::texel(&dds, 0.0), Some([1.75, 1.25, 0.5, 0.0]));
        assert_eq!(super::texel(&dds, 1.0), Some([0.0, 0.0, 2.0, 0.0]));
        dds[128] = 54;
        assert_eq!(super::texel(&dds, 0.0), None);
    }
}
