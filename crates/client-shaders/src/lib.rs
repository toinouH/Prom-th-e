// SPDX-License-Identifier: MIT
//! Shaders Slang de Prométhée.
//!
//! Le `build.rs` compile chaque `shaders/*.slang` en SPIR-V, le fait valider et
//! traduire par naga vers WGSL, HLSL, MSL et GLSL, et échoue si une seule cible
//! casse. Ce crate n'expose que ce que le client embarque : le SPIR-V (bureau)
//! et le WGSL (navigateur), plus la liste des points d'entrée.

/// Étage d'un point d'entrée.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stage {
    Vertex,
    Fragment,
    Compute,
}

/// Point d'entrée d'un shader, tel que Slang le déclare (`[shader("vertex")]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryPoint {
    pub name: &'static str,
    pub stage: Stage,
}

/// Un shader compilé et validé pour toutes les cibles au build.
#[derive(Debug)]
pub struct CompiledShader {
    /// Nom du fichier source, sans extension.
    pub name: &'static str,
    /// Module SPIR-V produit par Slang (backends de bureau).
    pub spirv: &'static [u8],
    /// Traduction WGSL produite par naga (client navigateur).
    pub wgsl: &'static str,
    /// Points d'entrée du module.
    pub entry_points: &'static [EntryPoint],
}

impl CompiledShader {
    /// Premier point d'entrée de l'étage demandé.
    pub fn entry_point(&self, stage: Stage) -> Option<&'static EntryPoint> {
        self.entry_points.iter().find(|entry| entry.stage == stage)
    }

    /// Point d'entrée nommé `name`, pour un étage qui en a plusieurs.
    pub fn named(&self, name: &str) -> Option<&'static EntryPoint> {
        self.entry_points.iter().find(|entry| entry.name == name)
    }

    /// Le SPIR-V en mots de 32 bits (petit-boutiste, l'ordre de Slang).
    pub fn spirv_words(&self) -> Vec<u32> {
        let (words, _) = self.spirv.as_chunks::<4>();
        words.iter().map(|word| u32::from_le_bytes(*word)).collect()
    }
}

include!(concat!(env!("OUT_DIR"), "/shaders.rs"));

#[cfg(test)]
mod tests {
    use super::*;

    const SPIRV_MAGIC: u32 = 0x0723_0203;

    #[test]
    fn every_shader_is_valid_spirv() {
        assert!(!ALL.is_empty());
        for shader in ALL {
            assert_eq!(shader.spirv.len() % 4, 0, "{} : taille SPIR-V", shader.name);
            assert_eq!(
                shader.spirv_words()[0],
                SPIRV_MAGIC,
                "{} : nombre magique",
                shader.name
            );
            assert!(
                !shader.entry_points.is_empty(),
                "{} : aucun point d'entrée",
                shader.name
            );
        }
    }

    #[test]
    fn triangle_has_both_stages_in_spirv_and_wgsl() {
        let vertex = TRIANGLE.entry_point(Stage::Vertex).expect("vertex");
        let fragment = TRIANGLE.entry_point(Stage::Fragment).expect("fragment");
        assert_eq!(vertex.name, "vertexMain");
        assert_eq!(fragment.name, "fragmentMain");
        assert!(TRIANGLE.wgsl.contains("@vertex"));
        assert!(TRIANGLE.wgsl.contains("fn vertexMain"));
        assert!(TRIANGLE.wgsl.contains("@fragment"));
    }

    #[test]
    fn triangle_bindings_follow_slang_layout() {
        assert_eq!(triangle::frame::GROUP, 0);
        assert_eq!(triangle::frame::BINDING, 0);
        assert_eq!(triangle::FrameParams::SIZE, 16);

        let params = triangle::FrameParams {
            tint: [1.0, 0.5, 0.25, 2.0],
        };
        let bytes = params.to_bytes();
        assert_eq!(bytes[0..4], 1.0f32.to_le_bytes());
        assert_eq!(bytes[4..8], 0.5f32.to_le_bytes());
        assert_eq!(bytes[8..12], 0.25f32.to_le_bytes());
        assert_eq!(bytes[12..16], 2.0f32.to_le_bytes());
    }
}
