// SPDX-License-Identifier: MIT
//! Niveaux de qualité du rendu.
//!
//! Un seul chemin de rendu (forward clusterisé) en trois niveaux. Le niveau
//! bas ne dépend ni du compute ni des storage buffers en fragment : c'est le
//! plancher OpenGL (HD 4400). Le joueur choisit un niveau, le GPU le plafonne.
//! Les visuels de gameplay (contours, lisibilité des capacités, barres de vie)
//! restent actifs à tous les niveaux.

use bevy::render::render_resource::DownlevelFlags;
use bevy::render::settings::WgpuLimits;

/// Niveau de qualité, du plus modeste au plus riche.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum QualityTier {
    /// Répartition des lumières sur CPU, éclairage surtout précalculé.
    Low,
    /// Répartition des lumières en compute, SSAO, 2 à 3 cascades d'ombres.
    #[default]
    Medium,
    /// Tout activé.
    High,
}

/// Ce que le GPU sait faire, pour ce qui décide du niveau maximal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuCapabilities {
    /// Shaders de compute (absents en GLES 3.0 / WebGL2).
    pub compute_shaders: bool,
    /// Storage buffers lisibles depuis les fragment shaders (listes de lumières).
    pub fragment_storage_buffers: bool,
}

impl GpuCapabilities {
    /// Déduit les capacités des informations « downlevel » et des limites de wgpu.
    pub fn from_wgpu(flags: DownlevelFlags, limits: &WgpuLimits) -> Self {
        Self {
            compute_shaders: flags.contains(DownlevelFlags::COMPUTE_SHADERS),
            fragment_storage_buffers: limits.max_storage_buffers_per_shader_stage > 0,
        }
    }

    /// Niveau le plus élevé que ce GPU peut tenir.
    /// Moyen et haut n'exigent rien de plus l'un que l'autre : la différence
    /// est de performance, laissée au choix du joueur.
    pub fn max_tier(&self) -> QualityTier {
        if self.compute_shaders && self.fragment_storage_buffers {
            QualityTier::High
        } else {
            QualityTier::Low
        }
    }

    /// Niveau effectivement utilisé pour un niveau demandé.
    pub fn effective_tier(&self, requested: QualityTier) -> QualityTier {
        requested.min(self.max_tier())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: GpuCapabilities = GpuCapabilities {
        compute_shaders: true,
        fragment_storage_buffers: true,
    };

    #[test]
    fn a_capable_gpu_keeps_the_requested_tier() {
        for tier in [QualityTier::Low, QualityTier::Medium, QualityTier::High] {
            assert_eq!(FULL.effective_tier(tier), tier);
        }
    }

    #[test]
    fn missing_compute_or_storage_caps_at_low() {
        let no_compute = GpuCapabilities {
            compute_shaders: false,
            ..FULL
        };
        let no_storage = GpuCapabilities {
            fragment_storage_buffers: false,
            ..FULL
        };
        assert_eq!(
            no_compute.effective_tier(QualityTier::High),
            QualityTier::Low
        );
        assert_eq!(
            no_storage.effective_tier(QualityTier::Medium),
            QualityTier::Low
        );
    }

    #[test]
    fn gles3_like_limits_are_low_tier() {
        let limits = WgpuLimits::downlevel_webgl2_defaults();
        let caps = GpuCapabilities::from_wgpu(DownlevelFlags::empty(), &limits);
        assert_eq!(caps.max_tier(), QualityTier::Low);

        let caps = GpuCapabilities::from_wgpu(DownlevelFlags::all(), &WgpuLimits::default());
        assert_eq!(caps.max_tier(), QualityTier::High);
    }
}
