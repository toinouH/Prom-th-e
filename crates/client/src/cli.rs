// SPDX-License-Identifier: MIT
//! Options de la ligne de commande.

use client_render::GraphicsBackend;
use client_render::backend::{self, UnknownBackend};

use crate::config::QualitySetting;

pub const USAGE: &str = "\
usage : promethee [options]

options :
  --backend <nom>  backend graphique : dx12, vulkan, metal, gl ou webgpu
                   (passe avant WGPU_BACKEND et promethee.toml)
  --quality <q>    low, medium, high ou custom (passe avant [graphics] quality)
  --hero <nom>     héros de resources/heroes/ à afficher (passe avant [preview])
  --no-hero        affiche le triangle de démonstration au lieu d'un héros
  --map <nom>      carte de resources/maps/ où jouer (passe avant [preview] map)
  --map-hide <liste>
                   parties de carte à masquer : « untextured » (matériaux sans
                   texture de couleur), « decal-sheets » (planches de décalques
                   superposés), « volumes » (volumes de collision, invisibles
                   en jeu) et/ou des shaders du jeu, ex. 0x28,0x32 ;
                   « none » : rien (défaut : decal-sheets,volumes)
  --map-overlay <liste>
                   shaders du jeu dessinés en couches superposées, mélangées
                   selon l'alpha des sommets (défaut : aucun)
  --map-uv <n>     jeu de coordonnées de texture des cartes (0 ou 1, défaut 0)
  --map-floor <y>  hauteur (mètres, repère de la carte) du sol où apparaître,
                   à la place du choix automatique (voir le journal)
  --orbit          visionneuse : la caméra tourne autour du héros, sans le piloter
  --connect <adr>  rejoint un serveur (hôte ou hôte:port, passe avant [server])
  --protocol <p>   promethee (défaut, serveur de Prométhée) ou orpheus (ORPHEUS, bouchon)
  --name <nom>     nom du joueur sur le serveur
  --runtime <dos>  runtime ORPHEUS (schémas des messages), passe avant [server] runtime
  --captures <plan>
                   enregistre une image PNG par vue du plan (fichier TOML,
                   voir README), puis quitte
  --fps            écrit les images par seconde dans le journal
  --size <LxH>     taille de la fenêtre en pixels, par exemple 1920x1080
  --turn <deg/s>   tourne la caméra toute seule, pour mesurer la fluidité
  --play           le héros court, saute et tire tout seul, pour la même raison
  --menu           ouvre le menu des réglages au lancement, pour le mesurer aussi
  -h, --help       affiche cette aide

Les autres réglages sont dans promethee.toml, à côté de l'exécutable.
Dans la fenêtre : clic pour capturer la souris, Échap pour ouvrir le menu des
réglages, ZQSD / WASD pour se déplacer, espace pour sauter, Ctrl gauche pour
s'accroupir, souris pour regarder,
clic gauche pour tirer, R pour recharger, V ou molette pour voir le héros de derrière.
Soldat 76 (--hero soldier-76) : Maj pour courir, clic droit pour les roquettes.
Réglages en jeu (écrits dans le journal) : F1 inspecte la visée, F2 / F3 avancée
des décalques, F4 / F5 opacité des vitres, F6 occlusion ambiante, F7 niveau
d'éclairage, F8 / F9 intensité des lumières de la carte, F10 ombres, F11 résolution
de rendu, F12 lissage des bords, N relief des surfaces, B reflets, G ombre
des toits, L ombres des lampes, [ et ] tournent le soleil (Maj : hauteur).";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    pub backend: Option<GraphicsBackend>,
    pub quality: Option<QualitySetting>,
    /// `Some("")` : aucun héros (`--no-hero`).
    pub hero: Option<String>,
    pub map: Option<String>,
    pub map_floor: Option<f32>,
    pub map_hide: Option<String>,
    pub map_overlay: Option<String>,
    pub map_uv: Option<u32>,
    pub connect: Option<String>,
    pub protocol: Option<String>,
    pub name: Option<String>,
    pub runtime: Option<String>,
    pub captures: Option<String>,
    pub fps: bool,
    pub turn: Option<f32>,
    /// Taille de la fenêtre, en pixels.
    pub size: Option<(u32, u32)>,
    /// Le héros joue tout seul.
    pub play: bool,
    pub menu: bool,
    pub orbit: bool,
    pub help: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CliError {
    Backend(UnknownBackend),
    MissingValue(&'static str),
    Number(&'static str, String),
    Quality(String),
    Unknown(String),
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Backend(error) => write!(f, "{error}"),
            Self::MissingValue(flag) => write!(f, "{flag} attend une valeur"),
            Self::Number(flag, value) => write!(f, "{flag} attend un nombre, pas « {value} »"),
            Self::Quality(name) => write!(
                f,
                "qualité « {name} » inconnue (choix : low, medium, high, custom)"
            ),
            Self::Unknown(arg) => write!(f, "option inconnue : {arg}"),
        }
    }
}

pub fn parse<I, S>(args: I) -> Result<Options, CliError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let args: Vec<String> = args.into_iter().map(|a| a.as_ref().to_owned()).collect();
    let mut options = Options {
        backend: backend::from_args(&args).map_err(CliError::Backend)?,
        ..Options::default()
    };
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => options.help = true,
            "--fps" => options.fps = true,
            "--quality" => {
                let name = iter.next().ok_or(CliError::MissingValue("--quality"))?;
                options.quality = Some(name.parse().map_err(|()| CliError::Quality(name.clone()))?);
            }
            "--turn" => {
                let value = iter.next().ok_or(CliError::MissingValue("--turn"))?;
                let speed = value.parse().ok().filter(|v: &f32| v.is_finite());
                let speed = speed.ok_or_else(|| CliError::Number("--turn", value.clone()))?;
                options.turn = Some(speed);
            }
            "--size" => {
                let value = iter.next().ok_or(CliError::MissingValue("--size"))?;
                let size = value.split_once('x').and_then(|(width, height)| {
                    let side = |text: &str| text.parse().ok().filter(|side| *side > 0);
                    Some((side(width)?, side(height)?))
                });
                let size = size.ok_or_else(|| CliError::Number("--size", value.clone()))?;
                options.size = Some(size);
            }
            "--play" => options.play = true,
            "--menu" => options.menu = true,
            "--orbit" => options.orbit = true,
            "--no-hero" => options.hero = Some(String::new()),
            "--hero" => {
                let name = iter.next().ok_or(CliError::MissingValue("--hero"))?;
                options.hero = Some(name.clone());
            }
            "--map" => {
                let name = iter.next().ok_or(CliError::MissingValue("--map"))?;
                options.map = Some(name.clone());
            }
            "--map-uv" => {
                let value = iter.next().ok_or(CliError::MissingValue("--map-uv"))?;
                let set = value
                    .parse::<u32>()
                    .ok()
                    .filter(|set| *set <= 1)
                    .ok_or_else(|| CliError::Number("--map-uv", value.clone()))?;
                options.map_uv = Some(set);
            }
            "--map-overlay" => {
                let value = iter.next().ok_or(CliError::MissingValue("--map-overlay"))?;
                options.map_overlay = Some(value.clone());
            }
            "--map-hide" => {
                let value = iter.next().ok_or(CliError::MissingValue("--map-hide"))?;
                options.map_hide = Some(value.clone());
            }
            "--map-floor" => {
                let value = iter.next().ok_or(CliError::MissingValue("--map-floor"))?;
                let y = value
                    .parse::<f32>()
                    .ok()
                    .filter(|y| y.is_finite())
                    .ok_or_else(|| CliError::Number("--map-floor", value.clone()))?;
                options.map_floor = Some(y);
            }
            "--captures" => {
                let plan = iter.next().ok_or(CliError::MissingValue("--captures"))?;
                options.captures = Some(plan.clone());
            }
            "--connect" => {
                let address = iter.next().ok_or(CliError::MissingValue("--connect"))?;
                options.connect = Some(address.clone());
            }
            "--protocol" => {
                let protocol = iter.next().ok_or(CliError::MissingValue("--protocol"))?;
                options.protocol = Some(protocol.clone());
            }
            "--runtime" => {
                let dir = iter.next().ok_or(CliError::MissingValue("--runtime"))?;
                options.runtime = Some(dir.clone());
            }
            "--name" => {
                let name = iter.next().ok_or(CliError::MissingValue("--name"))?;
                options.name = Some(name.clone());
            }
            // Déjà lu par `backend::from_args`.
            "--backend" => {
                iter.next();
            }
            other if other.starts_with("--backend=") => {}
            other if let Some(name) = other.strip_prefix("--hero=") => {
                options.hero = Some(name.to_owned());
            }
            other => return Err(CliError::Unknown(other.to_owned())),
        }
    }
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_option() {
        let options = parse(["--backend", "gl", "--hero", "soldier-76", "--fps"]).unwrap();
        assert_eq!(options.backend, Some(GraphicsBackend::OpenGl));
        assert_eq!(options.hero.as_deref(), Some("soldier-76"));
        assert!(options.fps && !options.help);
        assert_eq!(
            parse(["--hero=mannequin"]).unwrap().hero.as_deref(),
            Some("mannequin")
        );
        assert_eq!(parse(["--no-hero"]).unwrap().hero.as_deref(), Some(""));
        assert!(parse(["-h"]).unwrap().help);
        assert!(parse(["--orbit"]).unwrap().orbit);
        assert_eq!(
            parse(["--map", "practice-range"]).unwrap().map.as_deref(),
            Some("practice-range")
        );
        assert_eq!(
            parse(["--map-floor", "-12.5"]).unwrap().map_floor,
            Some(-12.5)
        );
        assert!(matches!(
            parse(["--map-floor", "haut"]),
            Err(CliError::Number(..))
        ));
        let options = parse(["--connect", "127.0.0.1", "--name", "Joueur"]).unwrap();
        assert_eq!(options.connect.as_deref(), Some("127.0.0.1"));
        assert_eq!(options.name.as_deref(), Some("Joueur"));
        let options = parse(["--runtime", "C:/runtime-104319"]).unwrap();
        assert_eq!(options.runtime.as_deref(), Some("C:/runtime-104319"));
        let options = parse(["--captures", "vues.toml"]).unwrap();
        assert_eq!(options.captures.as_deref(), Some("vues.toml"));
        assert_eq!(parse::<[&str; 0], &str>([]).unwrap(), Options::default());
    }

    #[test]
    fn rejects_unknown_or_incomplete_options() {
        assert_eq!(parse(["--vsync"]), Err(CliError::Unknown("--vsync".into())));
        assert_eq!(parse(["--hero"]), Err(CliError::MissingValue("--hero")));
        assert!(matches!(
            parse(["--backend", "dx11"]),
            Err(CliError::Backend(_))
        ));
    }
}
