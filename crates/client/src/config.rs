// SPDX-License-Identifier: MIT
//! Configuration du client : `promethee.toml`, à côté de l'exécutable.
//!
//! Un fichier absent est recréé avec les valeurs par défaut ; un fichier
//! invalide est signalé et les valeurs par défaut s'appliquent : une faute de
//! frappe ne doit jamais empêcher le jeu de démarrer.

use std::path::{Path, PathBuf};

use bevy::prelude::Resource;
use client_audio::Audio;
use client_render::GraphicsBackend;
use serde::{Deserialize, Serialize};

#[cfg(not(target_arch = "wasm32"))]
use crate::settings::Settings;

/// Nom du fichier de configuration.
pub const FILE_NAME: &str = "promethee.toml";

/// Contenu du fichier par défaut, commenté pour le joueur.
pub const DEFAULT_TOML: &str = include_str!("../promethee.toml");

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub graphics: Graphics,
    pub audio: Audio,
    pub assets: Assets,
    pub preview: Preview,
    pub server: Server,
    pub debug: Debug,
}

/// Protocole du serveur à rejoindre.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    /// Serveur de Prométhée (`promethee-server`), port UDP 7777 par défaut.
    #[default]
    Promethee,
    /// Serveur ORPHEUS (ou le bouchon), lobby TCP 3724 par défaut.
    Orpheus,
}

impl std::str::FromStr for Protocol {
    type Err = String;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "promethee" => Ok(Self::Promethee),
            "orpheus" => Ok(Self::Orpheus),
            other => Err(format!(
                "protocole « {other} » inconnu (promethee ou orpheus)"
            )),
        }
    }
}

/// Serveur à rejoindre au démarrage.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Server {
    /// `hôte` ou `hôte:port` ; vide = hors ligne.
    pub address: String,
    /// Protocole : `promethee` (défaut) ou `orpheus`.
    pub protocol: Protocol,
    /// Nom du joueur ; vide = compte local par défaut (serveur sur la même machine).
    pub name: String,
    /// Runtime ORPHEUS (schémas des messages) ; vide = variable `ORPHEUS_RUNTIME_DIR`.
    pub runtime: PathBuf,
}

/// Port du lobby d'ORPHEUS.
pub const DEFAULT_LOBBY_PORT: u16 = 3724;

/// Ajoute le port par défaut du lobby si l'adresse n'en a pas.
pub fn with_default_port(address: &str) -> String {
    let address = address.trim();
    let has_port = match address.rsplit_once(':') {
        // `[::1]:3724` ou `hôte:3724` ; une IPv6 nue a plusieurs « : ».
        Some((host, port)) => {
            port.parse::<u16>().is_ok() && (!host.contains(':') || host.ends_with(']'))
        }
        None => false,
    };
    if has_port {
        address.to_owned()
    } else {
        format!("{address}:{DEFAULT_LOBBY_PORT}")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Preview {
    /// Héros installé à afficher au démarrage ; vide = triangle de démonstration.
    pub hero: String,
    /// Carte installée (`resources/maps/<nom>/`) ; vide = sol en damier.
    pub map: String,
    /// Robots d'entraînement hors ligne.
    pub bots: usize,
}

impl Default for Preview {
    fn default() -> Self {
        Self {
            hero: "mannequin".to_owned(),
            map: String::new(),
            bots: 6,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Debug {
    /// Images par seconde dans le journal, chaque seconde.
    pub log_fps: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Assets {
    /// Dossier du contenu installé, relatif à l'exécutable ou absolu.
    pub dir: PathBuf,
}

impl Default for Assets {
    fn default() -> Self {
        Self {
            dir: PathBuf::from("resources"),
        }
    }
}

impl Assets {
    /// Chemin absolu du dossier, résolu par rapport au dossier de l'exécutable.
    pub fn resolve(&self, base: Option<&Path>) -> PathBuf {
        match base {
            Some(base) if self.dir.is_relative() => base.join(&self.dir),
            _ => self.dir.clone(),
        }
    }
}

#[derive(Resource, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Graphics {
    /// Réglages d'ensemble ; `Custom` : ceux qui suivent, un par un.
    pub quality: QualitySetting,
    /// Résolution de rendu, en fraction de celle de la fenêtre.
    pub render_scale: f32,
    /// Lissage des bords (MSAA ×4).
    pub antialiasing: bool,
    /// Images par seconde maximum ; 0 = pas de limite.
    pub max_fps: u32,
    /// Synchronisation verticale.
    pub vsync: bool,
    /// `"auto"` ou un nom de backend (voir [`GraphicsBackend`]).
    pub backend: String,
    /// Occlusion ambiante des matériaux.
    pub ambient_occlusion: bool,
    /// Relief des surfaces (textures de normales).
    pub relief: bool,
    /// Ambiance selon la part de ciel visible.
    pub sky_ambient: bool,
    /// Lampes de la carte cachées par la géométrie.
    pub lamp_shadows: bool,
    /// Reflets des surfaces brillantes et métalliques.
    pub reflections: ReflectionSetting,
    /// Niveau d'éclairage.
    pub lighting: LightingSetting,
    /// Qualité des ombres du soleil.
    pub shadows: ShadowSetting,
    /// Facteur d'intensité des lumières de la carte.
    pub light_scale: f32,
    /// Direction du soleil, en degrés.
    pub sun_azimuth: f32,
    pub sun_elevation: f32,
}

impl Default for Graphics {
    fn default() -> Self {
        Self {
            quality: QualitySetting::Custom,
            render_scale: 1.0,
            antialiasing: true,
            max_fps: 60,
            vsync: true,
            backend: "auto".to_owned(),
            ambient_occlusion: true,
            relief: true,
            sky_ambient: true,
            lamp_shadows: true,
            reflections: ReflectionSetting::Off,
            lighting: LightingSetting::Medium,
            shadows: ShadowSetting::Medium,
            light_scale: 1.0,
            sun_azimuth: 30.0,
            sun_elevation: 50.0,
        }
    }
}

/// `quality` : réglages d'ensemble.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QualitySetting {
    /// Petite puce graphique, comme l'Intel HD 4400.
    Low,
    Medium,
    High,
    /// Chaque réglage du fichier.
    #[default]
    Custom,
}

impl std::str::FromStr for QualitySetting {
    type Err = ();
    fn from_str(text: &str) -> Result<Self, ()> {
        match text {
            "low" => Ok(Self::Low),
            "medium" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            "custom" => Ok(Self::Custom),
            _ => Err(()),
        }
    }
}

/// `lighting` : niveau d'éclairage (voir [`client_render::LightingLevel`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LightingSetting {
    Low,
    #[default]
    Medium,
    High,
    Ultra,
}

/// `shadows` : qualité des ombres (voir [`client_render::ShadowQuality`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShadowSetting {
    Off,
    Low,
    #[default]
    Medium,
    High,
}

/// `reflections` : reflets (voir [`client_render::Reflections`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReflectionSetting {
    #[default]
    Off,
    Simple,
    Medium,
    /// `medium` avec la formule de Blinn-Phong, pour comparer.
    Blinn,
}

impl From<ReflectionSetting> for client_render::Reflections {
    fn from(setting: ReflectionSetting) -> Self {
        match setting {
            ReflectionSetting::Off => Self::Off,
            ReflectionSetting::Simple => Self::Simple,
            ReflectionSetting::Medium => Self::Medium,
            ReflectionSetting::Blinn => Self::Blinn,
        }
    }
}

impl From<LightingSetting> for client_render::LightingLevel {
    fn from(setting: LightingSetting) -> Self {
        match setting {
            LightingSetting::Low => Self::Low,
            LightingSetting::Medium => Self::Medium,
            LightingSetting::High => Self::High,
            LightingSetting::Ultra => Self::Ultra,
        }
    }
}

impl From<ShadowSetting> for client_render::ShadowQuality {
    fn from(setting: ShadowSetting) -> Self {
        match setting {
            ShadowSetting::Off => Self::Off,
            ShadowSetting::Low => Self::Low,
            ShadowSetting::Medium => Self::Medium,
            ShadowSetting::High => Self::High,
        }
    }
}

impl Graphics {
    /// Remplace les réglages de coût par ceux de `quality`. Les goûts (soleil,
    /// intensité, occlusion ambiante, limite d'images) ne bougent pas :
    /// l'occlusion vient d'une texture et ne coûte presque rien.
    pub fn apply_quality(&mut self) {
        let (scale, antialiasing, lighting, shadows) = match self.quality {
            QualitySetting::Custom => return,
            // Plus petit mais lissé : sans lissage, les bords en escalier
            // gênent à toutes les résolutions.
            QualitySetting::Low => (0.67, true, LightingSetting::Low, ShadowSetting::Off),
            QualitySetting::Medium => (1.0, true, LightingSetting::Medium, ShadowSetting::Medium),
            QualitySetting::High => (1.0, true, LightingSetting::High, ShadowSetting::High),
        };
        self.relief = self.quality != QualitySetting::Low;
        if self.quality == QualitySetting::Low {
            self.reflections = ReflectionSetting::Off;
        }
        self.render_scale = scale;
        self.antialiasing = antialiasing;
        self.lighting = lighting;
        self.shadows = shadows;
    }

    pub fn resolution(&self) -> client_render::Resolution {
        client_render::Resolution {
            scale: self.render_scale,
            antialiasing: self.antialiasing,
        }
    }

    /// Réglages d'éclairage du rendu. `fixed_sun` : soleil fixe (en jeu) ;
    /// sinon lumière liée à la caméra (visionneuse).
    pub fn lighting(&self, fixed_sun: bool) -> client_render::Lighting {
        use client_render::Sun;
        client_render::Lighting {
            occlusion: self.ambient_occlusion,
            relief: self.relief,
            sky: self.sky_ambient,
            lamp_shadows: self.lamp_shadows,
            reflections: self.reflections.into(),
            level: self.lighting.into(),
            light_scale: if self.light_scale.is_finite() {
                self.light_scale.clamp(0.0, 100.0)
            } else {
                1.0
            },
            sun: fixed_sun.then_some(Sun {
                azimuth: self.sun_azimuth,
                elevation: self.sun_elevation.clamp(-90.0, 90.0),
            }),
            shadows: self.shadows.into(),
        }
    }
}

impl Graphics {
    /// Backend demandé, `None` pour `"auto"`.
    pub fn backend(
        &self,
    ) -> Result<Option<GraphicsBackend>, client_render::backend::UnknownBackend> {
        if self.backend.trim().eq_ignore_ascii_case("auto") {
            Ok(None)
        } else {
            self.backend.parse().map(Some)
        }
    }
}

impl Config {
    pub fn parse(text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(text)
    }
}

/// Dossier de l'exécutable, base des chemins relatifs.
pub fn exe_dir() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.to_owned())
}

/// Emplacement du fichier : `PROMETHEE_CONFIG`, sinon à côté de l'exécutable.
pub fn path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PROMETHEE_CONFIG") {
        return Some(PathBuf::from(path));
    }
    Some(exe_dir()?.join(FILE_NAME))
}

/// Charge la configuration. Les problèmes sont renvoyés sous forme de
/// messages pour le journal, jamais d'erreur bloquante.
pub fn load(path: Option<&Path>) -> (Config, Vec<String>) {
    let mut notes = Vec::new();
    let Some(path) = path else {
        notes.push("emplacement de la configuration inconnu : valeurs par défaut".to_owned());
        return (Config::default(), notes);
    };
    match std::fs::read_to_string(path) {
        Ok(text) => match Config::parse(&text) {
            Ok(config) => {
                notes.push(format!("configuration lue : {}", path.display()));
                (config, notes)
            }
            Err(error) => {
                notes.push(format!(
                    "{} invalide, valeurs par défaut utilisées : {error}",
                    path.display()
                ));
                (Config::default(), notes)
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match std::fs::write(path, DEFAULT_TOML) {
                Ok(()) => notes.push(format!("configuration créée : {}", path.display())),
                Err(error) => notes.push(format!(
                    "impossible de créer {} ({error}) : valeurs par défaut",
                    path.display()
                )),
            }
            (Config::default(), notes)
        }
        Err(error) => {
            notes.push(format!(
                "lecture de {} impossible ({error}) : valeurs par défaut",
                path.display()
            ));
            (Config::default(), notes)
        }
    }
}

/// Écrit les sections `[graphics]` et `[audio]` dans le fichier, en gardant ses
/// commentaires et ses autres sections. Un fichier illisible n'est pas touché.
#[cfg(not(target_arch = "wasm32"))]
pub fn save(path: &Path, settings: &Settings) -> Result<(), String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => DEFAULT_TOML.to_owned(),
        Err(error) => return Err(error.to_string()),
    };
    let text = with_section(&text, "graphics", &settings.graphics)?;
    let text = with_section(&text, "audio", &settings.audio)?;
    // Écriture à côté puis remplacement : une coupure ne laisse pas un
    // fichier à moitié écrit.
    let draft = path.with_extension("toml.nouveau");
    std::fs::write(&draft, text).map_err(|e| e.to_string())?;
    std::fs::rename(&draft, path).map_err(|e| e.to_string())
}

#[cfg(not(target_arch = "wasm32"))]
fn with_section(text: &str, name: &str, settings: &impl Serialize) -> Result<String, String> {
    use toml_edit::{DocumentMut, Item, Table, value};
    let mut document: DocumentMut = text.parse().map_err(|e| format!("{e}"))?;
    let values = toml::Table::try_from(settings).map_err(|e| e.to_string())?;
    let section = document
        .entry(name)
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or_else(|| format!("[{name}] n'est pas une section"))?;
    for (key, new) in values {
        let mut item = match new {
            toml::Value::String(text) => value(text),
            toml::Value::Boolean(on) => value(on),
            toml::Value::Integer(number) => value(number),
            // Les réglages sont des f32 : sans arrondi, 0,67 s'écrirait
            // 0.6700000166893005.
            toml::Value::Float(number) => value((number * 1e4).round() / 1e4),
            other => return Err(format!("{key} : {other} non pris en charge")),
        };
        match section.get_mut(&key) {
            // Remplacée sur place : les commentaires au-dessus tiennent à la
            // clé, celui en fin de ligne à la valeur.
            Some(old) => {
                if let (Some(old), Some(new)) = (old.as_value(), item.as_value_mut()) {
                    *new.decor_mut() = old.decor().clone();
                }
                *old = item;
            }
            None => {
                section.insert(&key, item);
            }
        }
    }
    let written = document.to_string().replace("\r\n", "\n");
    // Fins de ligne de Windows : gardées si le fichier en a.
    Ok(if text.contains("\r\n") {
        written.replace('\n', "\r\n")
    } else {
        written
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_file_matches_the_defaults() {
        assert_eq!(Config::parse(DEFAULT_TOML).unwrap(), Config::default());
    }

    #[test]
    fn saving_keeps_comments_and_other_sections() {
        let graphics = Graphics {
            render_scale: 0.67,
            shadows: ShadowSetting::Off,
            max_fps: 0,
            ..Graphics::default()
        };
        let text = with_section(DEFAULT_TOML, "graphics", &graphics).unwrap();
        let config = Config::parse(&text).unwrap();
        assert_eq!(config.graphics, graphics);
        assert_eq!(config.preview, Preview::default());
        assert!(text.contains("render_scale = 0.67"), "{text}");
        let comments = |t: &str| -> Vec<String> {
            t.lines()
                .filter(|l| l.starts_with('#'))
                .map(str::to_owned)
                .collect()
        };
        assert_eq!(comments(&text), comments(DEFAULT_TOML));
        // Rien à changer : fichier identique, à l'octet près, quelles que
        // soient ses fins de ligne.
        let unix = DEFAULT_TOML.replace("\r\n", "\n");
        for original in [unix.replace('\n', "\r\n"), unix] {
            let same = with_section(&original, "graphics", &Graphics::default()).unwrap();
            assert_eq!(same, original);
        }
        // Fichier réduit par le joueur, avec un commentaire en fin de ligne.
        let short = "[graphics]\nmax_fps = 60 # mon écran\n\n[server]\nname = \"Moi\"\n";
        let text = with_section(short, "graphics", &graphics).unwrap();
        assert!(text.contains("max_fps = 0 # mon écran"), "{text}");
        assert_eq!(Config::parse(&text).unwrap().server.name, "Moi");
        assert!(with_section("[graphics\n", "graphics", &graphics).is_err());
    }

    #[test]
    fn quality_replaces_costly_settings_only() {
        let mut graphics = Config::parse(
            "[graphics]\nquality = \"low\"\nshadows = \"high\"\nreflections = \"medium\"\nlight_scale = 2.0\nmax_fps = 30\n",
        )
        .unwrap()
        .graphics;
        graphics.apply_quality();
        assert_eq!(graphics.shadows, ShadowSetting::Off);
        assert!(!graphics.relief);
        assert_eq!(graphics.reflections, ReflectionSetting::Off);
        assert!(graphics.render_scale < 1.0 && graphics.antialiasing);
        assert_eq!((graphics.light_scale, graphics.max_fps), (2.0, 30));

        let mut custom = Config::parse("[graphics]\nrender_scale = 0.5\n")
            .unwrap()
            .graphics;
        custom.apply_quality();
        assert_eq!(custom.resolution().scale, 0.5);
        assert!(custom.antialiasing);
    }

    #[test]
    fn partial_files_keep_other_defaults() {
        let config = Config::parse("[graphics]\nmax_fps = 144\n").unwrap();
        assert_eq!(config.graphics.max_fps, 144);
        assert!(config.graphics.vsync);
        assert_eq!(config.graphics.backend().unwrap(), None);
    }

    #[test]
    fn assets_dir_is_resolved_against_the_executable() {
        let assets = Assets::default();
        assert_eq!(
            assets.resolve(Some(Path::new("/jeu"))),
            Path::new("/jeu/resources")
        );
        let absolute = Config::parse("[assets]\ndir = \"/data/promethee\"\n").unwrap();
        assert_eq!(
            absolute.assets.resolve(Some(Path::new("/jeu"))),
            Path::new("/data/promethee")
        );
    }

    #[test]
    fn server_defaults_to_offline_and_lobby_port() {
        assert!(Config::default().server.address.is_empty());
        let config =
            Config::parse("[server]\naddress = \"127.0.0.1\"\nname = \"Joueur\"\n").unwrap();
        assert_eq!(config.server.name, "Joueur");
        assert_eq!(with_default_port(&config.server.address), "127.0.0.1:3724");
        assert_eq!(
            with_default_port("orpheus.example:4000"),
            "orpheus.example:4000"
        );
        assert_eq!(with_default_port("[::1]:3724"), "[::1]:3724");
    }

    #[test]
    fn preview_hero_can_be_chosen_or_disabled() {
        assert_eq!(Config::default().preview.hero, "mannequin");
        let config = Config::parse("[preview]\nhero = \"soldier-76\"\n").unwrap();
        assert_eq!(config.preview.hero, "soldier-76");
        let config = Config::parse("[preview]\nhero = \"\"\n").unwrap();
        assert!(config.preview.hero.is_empty());
    }

    #[test]
    fn typos_and_unknown_backends_are_reported() {
        assert!(Config::parse("[graphics]\nmax_fsp = 30\n").is_err());
        let config = Config::parse("[graphics]\nbackend = \"dx11\"\n").unwrap();
        assert!(config.graphics.backend().is_err());
        let config = Config::parse("[graphics]\nbackend = \"GL\"\n").unwrap();
        assert_eq!(
            config.graphics.backend().unwrap(),
            Some(GraphicsBackend::OpenGl)
        );
    }

    #[test]
    fn missing_file_is_created_with_defaults() {
        let dir = std::env::temp_dir().join(format!("promethee-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        let _ = std::fs::remove_file(&path);

        let (config, _) = load(Some(&path));
        assert_eq!(config, Config::default());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), DEFAULT_TOML);

        std::fs::write(&path, "pas du toml").unwrap();
        let (config, notes) = load(Some(&path));
        assert_eq!(config, Config::default());
        assert!(notes[0].contains("invalide"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
