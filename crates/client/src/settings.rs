// SPDX-License-Identifier: MIT
//! Réglages en cours de jeu.
//!
//! [`Graphics`] et [`Audio`] sont la seule source : le menu et les touches les
//! modifient ([`Live`]). Le moteur de son lit la seconde ; [`apply`] reporte la
//! première au rendu, à la fenêtre et au limiteur. Chaque ligne du
//! menu est une [`Row`] : ajouter un réglage, c'est ajouter une ligne ici.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::window::{PresentMode, PrimaryWindow};
use client_audio::{Audio, Family, Profile};

use crate::config::{Graphics, LightingSetting, QualitySetting, ReflectionSetting, ShadowSetting};

/// Tout ce que le menu règle.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub graphics: Graphics,
    pub audio: Audio,
}

/// Les réglages en vigueur.
#[derive(SystemParam)]
pub struct Live<'w> {
    graphics: ResMut<'w, Graphics>,
    audio: ResMut<'w, Audio>,
}

impl Live<'_> {
    pub fn now(&self) -> Settings {
        Settings {
            graphics: self.graphics.clone(),
            audio: *self.audio,
        }
    }

    /// Modifie les réglages ; faux si rien n'a changé.
    pub fn change(&mut self, edit: impl FnOnce(&mut Settings)) -> bool {
        let mut next = self.now();
        edit(&mut next);
        let graphics = self.graphics.set_if_neq(next.graphics);
        self.audio.set_if_neq(next.audio) || graphics
    }
}

/// Un réglage du menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Row {
    Quality,
    RenderScale,
    Antialiasing,
    Lighting,
    Shadows,
    Relief,
    Reflections,
    Occlusion,
    SkyAmbient,
    LampShadows,
    MaxFps,
    Vsync,
    Backend,
    LightScale,
    SunAzimuth,
    SunElevation,
    Volume,
    /// Volume d'une famille de sons.
    Family(Family),
    Listening,
}

/// Bornes et pas d'un curseur.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range {
    pub min: f32,
    pub max: f32,
    pub step: f32,
}

const SCALES: [f32; 4] = [0.5, 0.67, 0.75, 1.0];
const LIMITS: [u32; 5] = [30, 60, 120, 240, 0];
/// Moteurs de la plateforme : valeur du fichier, puis nom affiché.
#[cfg(windows)]
const BACKENDS: (&[&str], &[&str]) = (
    &["auto", "dx12", "vulkan", "gl"],
    &["Auto", "DX12", "Vulkan", "OpenGL"],
);
#[cfg(target_os = "macos")]
const BACKENDS: (&[&str], &[&str]) = (&["auto", "metal"], &["Auto", "Metal"]);
#[cfg(target_arch = "wasm32")]
const BACKENDS: (&[&str], &[&str]) = (&["auto"], &["Auto (WebGPU)"]);
#[cfg(not(any(windows, target_os = "macos", target_arch = "wasm32")))]
const BACKENDS: (&[&str], &[&str]) = (&["auto", "vulkan", "gl"], &["Auto", "Vulkan", "OpenGL"]);
/// Profils d'écoute, dans l'ordre du menu.
const PROFILES: [Profile; 3] = [Profile::Studio, Profile::Headphones, Profile::Speakers];
const ON_OFF: [&str; 2] = ["Non", "Oui"];

impl Row {
    /// Lignes par rubrique, dans l'ordre du menu.
    pub const SECTIONS: [(&str, &[Self]); 4] = [
        (
            "Qualité",
            &[
                Self::Quality,
                Self::RenderScale,
                Self::Antialiasing,
                Self::Lighting,
                Self::Shadows,
                Self::Relief,
                Self::Reflections,
                Self::Occlusion,
                Self::SkyAmbient,
                Self::LampShadows,
            ],
        ),
        ("Affichage", &[Self::MaxFps, Self::Vsync, Self::Backend]),
        (
            "Éclairage de la carte",
            &[Self::LightScale, Self::SunAzimuth, Self::SunElevation],
        ),
        (
            "Son",
            &[
                Self::Volume,
                Self::Family(Family::Weapons),
                Self::Family(Family::Abilities),
                Self::Family(Family::Moves),
                Self::Family(Family::Impacts),
                Self::Family(Family::Hits),
                Self::Listening,
            ],
        ),
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Quality => "Qualité globale",
            Self::RenderScale => "Résolution de rendu",
            Self::Antialiasing => "Lissage des bords",
            Self::Lighting => "Lumières",
            Self::Shadows => "Ombres du soleil",
            Self::Relief => "Relief des surfaces",
            Self::Reflections => "Reflets",
            Self::Occlusion => "Occlusion ambiante",
            Self::SkyAmbient => "Ombre des toits",
            Self::LampShadows => "Ombres des lampes",
            Self::MaxFps => "Images par seconde",
            Self::Vsync => "Synchronisation verticale",
            Self::Backend => "Moteur (au redémarrage)",
            Self::LightScale => "Intensité des lampes",
            Self::SunAzimuth => "Direction du soleil",
            Self::SunElevation => "Hauteur du soleil",
            Self::Volume => "Volume général",
            Self::Family(Family::Weapons) => "Armes",
            Self::Family(Family::Abilities) => "Capacités",
            Self::Family(Family::Moves) => "Pas et sauts",
            Self::Family(Family::Impacts) => "Impacts",
            Self::Family(Family::Hits) => "Touches",
            Self::Listening => "Écoute",
        }
    }

    /// Choix proposés ; vide pour un curseur (voir [`Self::range`]).
    pub fn options(self) -> &'static [&'static str] {
        match self {
            Self::Quality => &["Basse", "Moyenne", "Élevée", "Personnalisée"],
            Self::RenderScale => &["50 %", "67 %", "75 %", "100 %"],
            Self::Lighting => &["Basse", "Moyenne", "Élevée", "Ultra"],
            Self::Shadows => &["Non", "Basses", "Moyennes", "Élevées"],
            Self::Reflections => &["Non", "Simples", "Moyens"],
            Self::MaxFps => &["30", "60", "120", "240", "Sans limite"],
            Self::Backend => BACKENDS.1,
            Self::Listening => &["Référence studio", "Casque 3D", "Enceintes"],
            Self::Antialiasing
            | Self::Relief
            | Self::Occlusion
            | Self::SkyAmbient
            | Self::LampShadows
            | Self::Vsync => &ON_OFF,
            Self::LightScale
            | Self::SunAzimuth
            | Self::SunElevation
            | Self::Volume
            | Self::Family(_) => &[],
        }
    }

    /// Choix actuel ; `None` si la valeur du fichier n'est pas proposée.
    pub fn selected(self, settings: &Settings) -> Option<usize> {
        let g = &settings.graphics;
        match self {
            Self::Quality => Some(match g.quality {
                QualitySetting::Low => 0,
                QualitySetting::Medium => 1,
                QualitySetting::High => 2,
                QualitySetting::Custom => 3,
            }),
            Self::RenderScale => SCALES
                .iter()
                .position(|s| (s - g.render_scale).abs() < 0.005),
            Self::Antialiasing => Some(usize::from(g.antialiasing)),
            Self::Lighting => Some(match g.lighting {
                LightingSetting::Low => 0,
                LightingSetting::Medium => 1,
                LightingSetting::High => 2,
                LightingSetting::Ultra => 3,
            }),
            Self::Shadows => Some(match g.shadows {
                ShadowSetting::Off => 0,
                ShadowSetting::Low => 1,
                ShadowSetting::Medium => 2,
                ShadowSetting::High => 3,
            }),
            Self::Relief => Some(usize::from(g.relief)),
            Self::Reflections => match g.reflections {
                ReflectionSetting::Off => Some(0),
                ReflectionSetting::Simple => Some(1),
                ReflectionSetting::Medium => Some(2),
                ReflectionSetting::Blinn => None,
            },
            Self::Occlusion => Some(usize::from(g.ambient_occlusion)),
            Self::SkyAmbient => Some(usize::from(g.sky_ambient)),
            Self::LampShadows => Some(usize::from(g.lamp_shadows)),
            Self::MaxFps => LIMITS.iter().position(|l| *l == g.max_fps),
            Self::Vsync => Some(usize::from(g.vsync)),
            Self::Backend => {
                let name = g.backend.trim().to_ascii_lowercase();
                BACKENDS.0.iter().position(|b| *b == name)
            }
            Self::Listening => PROFILES
                .iter()
                .position(|profile| *profile == settings.audio.profile),
            Self::LightScale
            | Self::SunAzimuth
            | Self::SunElevation
            | Self::Volume
            | Self::Family(_) => None,
        }
    }

    /// Prend le choix `index`. Modifier un réglage que la qualité globale fixe
    /// la fait passer à « personnalisée ».
    pub fn choose(self, settings: &mut Settings, index: usize) {
        if index >= self.options().len() {
            return;
        }
        let g = &mut settings.graphics;
        let on = index == 1;
        match self {
            Self::Quality => {
                g.quality = [
                    QualitySetting::Low,
                    QualitySetting::Medium,
                    QualitySetting::High,
                    QualitySetting::Custom,
                ][index];
                g.apply_quality();
            }
            Self::RenderScale => g.render_scale = SCALES[index],
            Self::Antialiasing => g.antialiasing = on,
            Self::Lighting => {
                g.lighting = [
                    LightingSetting::Low,
                    LightingSetting::Medium,
                    LightingSetting::High,
                    LightingSetting::Ultra,
                ][index];
            }
            Self::Shadows => {
                g.shadows = [
                    ShadowSetting::Off,
                    ShadowSetting::Low,
                    ShadowSetting::Medium,
                    ShadowSetting::High,
                ][index];
            }
            Self::Relief => g.relief = on,
            Self::Reflections => {
                g.reflections = [
                    ReflectionSetting::Off,
                    ReflectionSetting::Simple,
                    ReflectionSetting::Medium,
                ][index];
            }
            Self::Occlusion => g.ambient_occlusion = on,
            Self::SkyAmbient => g.sky_ambient = on,
            Self::LampShadows => g.lamp_shadows = on,
            Self::MaxFps => g.max_fps = LIMITS[index],
            Self::Vsync => g.vsync = on,
            Self::Backend => g.backend = BACKENDS.0[index].to_owned(),
            Self::Listening => settings.audio.profile = PROFILES[index],
            Self::LightScale
            | Self::SunAzimuth
            | Self::SunElevation
            | Self::Volume
            | Self::Family(_) => {}
        }
        if matches!(
            self,
            Self::RenderScale
                | Self::Antialiasing
                | Self::Lighting
                | Self::Shadows
                | Self::Relief
                | Self::Reflections
        ) {
            g.quality = QualitySetting::Custom;
        }
    }

    /// Choix suivant, en boucle.
    pub fn cycle(self, settings: &mut Settings) {
        let count = self.options().len().max(1);
        let next = self
            .selected(settings)
            .map_or(0, |index| (index + 1) % count);
        self.choose(settings, next);
    }

    /// Bornes d'un curseur ; `None` pour une liste de choix.
    pub fn range(self) -> Option<Range> {
        let range = |min, max, step| Some(Range { min, max, step });
        match self {
            Self::LightScale => range(0.0, 5.0, 0.1),
            Self::SunAzimuth => range(0.0, 360.0, 5.0),
            Self::SunElevation => range(5.0, 90.0, 5.0),
            Self::Volume | Self::Family(_) => range(0.0, 1.0, 0.05),
            _ => None,
        }
    }

    pub fn value(self, settings: &Settings) -> f32 {
        let g = &settings.graphics;
        match self {
            Self::LightScale => g.light_scale,
            Self::SunAzimuth => g.sun_azimuth,
            Self::SunElevation => g.sun_elevation,
            Self::Volume => settings.audio.volume,
            Self::Family(family) => settings.audio.family(family),
            _ => 0.0,
        }
    }

    /// Place un curseur, arrondi à son pas.
    pub fn set_value(self, settings: &mut Settings, value: f32) {
        let Some(range) = self.range().filter(|_| value.is_finite()) else {
            return;
        };
        let value = ((value / range.step).round() * range.step).clamp(range.min, range.max);
        let g = &mut settings.graphics;
        match self {
            Self::LightScale => g.light_scale = value,
            Self::SunAzimuth => g.sun_azimuth = value,
            Self::SunElevation => g.sun_elevation = value,
            Self::Volume => settings.audio.volume = value,
            Self::Family(family) => *settings.audio.family_mut(family) = value,
            _ => {}
        }
    }

    /// Valeur actuelle, telle qu'affichée.
    pub fn text(self, settings: &Settings) -> String {
        let g = &settings.graphics;
        match self {
            Self::LightScale => format!("× {:.1}", g.light_scale),
            Self::SunAzimuth => format!("{:.0}°", g.sun_azimuth),
            Self::SunElevation => format!("{:.0}°", g.sun_elevation),
            Self::Volume | Self::Family(_) => format!("{:.0} %", self.value(settings) * 100.0),
            _ => match self.selected(settings) {
                Some(index) => self.options()[index].to_owned(),
                None => "autre".to_owned(),
            },
        }
    }
}

/// Raccourcis de jeu : la touche passe au choix suivant.
const SHORTCUTS: [(KeyCode, &str, Row); 9] = [
    (KeyCode::KeyL, "L", Row::LampShadows),
    (KeyCode::KeyG, "G", Row::SkyAmbient),
    (KeyCode::F6, "F6", Row::Occlusion),
    (KeyCode::F7, "F7", Row::Lighting),
    (KeyCode::F10, "F10", Row::Shadows),
    (KeyCode::F11, "F11", Row::RenderScale),
    (KeyCode::F12, "F12", Row::Antialiasing),
    (KeyCode::KeyN, "N", Row::Relief),
    (KeyCode::KeyB, "B", Row::Reflections),
];

/// Touches de réglage, écrites dans le journal :
/// - [`SHORTCUTS`] : choix suivant ;
/// - F8 / F9 : intensité des lampes ÷ ou × 1,25 ;
/// - [ / ] : soleil tourné de 15° (azimut), avec Maj : hauteur ± 5°.
pub fn shortcuts(keys: Res<ButtonInput<KeyCode>>, mut live: Live) {
    for (key, name, row) in SHORTCUTS {
        if keys.just_pressed(key) {
            live.change(|settings| row.cycle(settings));
            info!("{} : {} ({name})", row.label(), row.text(&live.now()));
        }
    }
    let direction = |down, up| match (keys.just_pressed(down), keys.just_pressed(up)) {
        (true, false) => Some(-1.0),
        (false, true) => Some(1.0),
        _ => None,
    };
    let graphics = &mut live.graphics;
    if let Some(way) = direction(KeyCode::F8, KeyCode::F9) {
        graphics.light_scale = (graphics.light_scale * 1.25_f32.powf(way)).clamp(0.01, 100.0);
        info!(
            "intensité des lampes : × {:.2} (F8 / F9)",
            graphics.light_scale
        );
    }
    if let Some(way) = direction(KeyCode::BracketLeft, KeyCode::BracketRight) {
        if keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]) {
            graphics.sun_elevation = (graphics.sun_elevation + way * 5.0).clamp(5.0, 90.0);
        } else {
            graphics.sun_azimuth = (graphics.sun_azimuth + way * 15.0).rem_euclid(360.0);
        }
        info!(
            "soleil : azimut {:.0}°, hauteur {:.0}° ([ / ], Maj pour la hauteur)",
            graphics.sun_azimuth, graphics.sun_elevation
        );
    }
}

/// Reporte les réglages quand ils changent.
pub fn apply(
    graphics: Res<Graphics>,
    mut lighting: ResMut<client_render::Lighting>,
    mut resolution: ResMut<client_render::Resolution>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
) {
    if !graphics.is_changed() || graphics.is_added() {
        return; // au démarrage, tout est déjà en place
    }
    lighting.set_if_neq(graphics.lighting(true));
    resolution.set_if_neq(graphics.resolution());
    let wanted = present_mode(graphics.vsync);
    for mut window in &mut windows {
        if window.present_mode != wanted {
            window.present_mode = wanted;
        }
    }
}

pub fn present_mode(vsync: bool) -> PresentMode {
    if vsync {
        PresentMode::AutoVsync
    } else {
        PresentMode::AutoNoVsync
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> impl Iterator<Item = Row> {
        Row::SECTIONS
            .iter()
            .flat_map(|(_, rows)| rows.iter().copied())
    }

    #[test]
    fn every_choice_is_kept_and_named() {
        for row in rows() {
            let options = row.options();
            assert_ne!(options.is_empty(), row.range().is_none(), "{row:?}");
            for (index, name) in options.iter().enumerate() {
                let mut settings = Settings::default();
                row.choose(&mut settings, index);
                assert_eq!(row.selected(&settings), Some(index), "{row:?} : {name}");
                assert_eq!(row.text(&settings), *name);
            }
        }
    }

    #[test]
    fn cycling_visits_every_choice() {
        for row in rows().filter(|row| row.range().is_none()) {
            let mut settings = Settings::default();
            let start = row.selected(&settings);
            for _ in row.options() {
                row.cycle(&mut settings);
            }
            assert_eq!(row.selected(&settings), start, "{row:?}");
        }
        // Une valeur absente du menu (fichier) repart du premier choix.
        let mut settings = Settings::default();
        settings.graphics.max_fps = 144;
        assert_eq!(Row::MaxFps.text(&settings), "autre");
        Row::MaxFps.cycle(&mut settings);
        assert_eq!(settings.graphics.max_fps, 30);
    }

    #[test]
    fn a_detail_change_makes_the_quality_custom() {
        let mut settings = Settings::default();
        Row::Quality.choose(&mut settings, 0);
        assert_eq!(settings.graphics.shadows, ShadowSetting::Off);
        Row::Vsync.choose(&mut settings, 0);
        assert_eq!(
            settings.graphics.quality,
            QualitySetting::Low,
            "sans rapport"
        );
        Row::Shadows.choose(&mut settings, 2);
        assert_eq!(settings.graphics.quality, QualitySetting::Custom);
        assert!(
            settings.graphics.render_scale < 1.0,
            "le reste ne bouge pas"
        );
    }

    #[test]
    fn sliders_snap_to_their_step_and_bounds() {
        let mut settings = Settings::default();
        Row::SunElevation.set_value(&mut settings, 47.4);
        assert_eq!(settings.graphics.sun_elevation, 45.0);
        Row::SunElevation.set_value(&mut settings, -300.0);
        assert_eq!(settings.graphics.sun_elevation, 5.0);
        Row::SunElevation.set_value(&mut settings, f32::NAN);
        assert_eq!(settings.graphics.sun_elevation, 5.0);
    }
}
