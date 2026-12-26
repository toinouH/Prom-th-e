// SPDX-License-Identifier: MIT
//! Mode capture (`--captures <plan.toml>`) : place la caméra à des endroits
//! choisis, enregistre une image PNG de chacun, puis quitte. Peut aussi faire
//! courir le héros sur un trajet fixe et mesurer les images par seconde.
//!
//! Sert à comparer le rendu d'une version à l'autre sans jouer. Le plan :
//!
//! ```toml
//! out = "captures"          # dossier des images, relatif au plan
//! map = "practice-range"    # carte à charger (--map passe avant)
//! size = [1600, 900]        # facultatif : fenêtre et images, en pixels
//!
//! [[view]]
//! name = "pilier"           # nom du fichier : pilier.png
//! eye = [12.0, 3.0, -4.0]   # comme dans la ligne « vue » écrite par F1
//! target = [10.0, 2.0, 0.0]
//! lighting = "high"         # facultatif, comme dans [graphics]
//! shadows = "off"           # facultatif
//! ambient_occlusion = true  # facultatif
//! relief = true             # facultatif
//! sky_ambient = true        # facultatif
//! lamp_shadows = true       # facultatif
//! reflections = "medium"    # facultatif
//! sun = [30.0, 50.0]        # facultatif : azimut et hauteur, en degrés
//! render_scale = 0.75       # facultatif
//! antialiasing = false      # facultatif
//! menu = true               # facultatif : menu des réglages ouvert
//!
//! [[path]]                  # après les vues
//! name = "course"
//! points = [[0.0, 0.0, 0.0], [10.0, 0.0, 5.0]] # pieds du héros
//! speed = 5.5               # mètres par seconde
//! sweep = 60.0              # la tête tourne de ± 60° autour de la marche
//! laps = 2                  # allers-retours (défaut 1)
//! # lighting, shadows, render_scale... : comme pour une vue
//! ```
//!
//! Un plan qui contient un trajet coupe `vsync` et `max_fps`, et active les
//! mesures de `--fps`. Si sa carte manque, le jeu s'arrête avec une erreur :
//! mesurer un terrain vide ne voudrait rien dire.
//!
//! Les images viennent de la carte du joueur : à garder chez lui, jamais dans
//! le dépôt.

use std::path::{Path, PathBuf};
use std::time::Instant;

use bevy::app::AppExit;
use bevy::prelude::*;
use bevy::render::renderer::RenderAdapter;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured, save_to_disk};
use client_net::game::PlayerState;
use client_render::resolution::MIN_SCALE;
use client_render::{Lighting, ModelCamera, RenderPending, Resolution, Sun};
use serde::Deserialize;

use crate::config::{LightingSetting, ReflectionSetting, ShadowSetting};
use crate::menu::Menu;
use crate::probes::Baked;
use crate::sandbox::Input;
use crate::sim::Game;

/// Taille de la fenêtre par défaut, donc des images, en pixels.
const SIZE: (u32, u32) = (1600, 900);
/// Résultats des trajets, écrits dans le dossier `out`.
const REPORT: &str = "rapport.txt";
/// Images d'attente avant la première vue (envoi de la carte, pipelines).
const WARMUP: u32 = 120;
/// Images d'attente entre un changement de vue et sa capture.
const SETTLE: u32 = 10;

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    #[serde(default = "default_out")]
    out: PathBuf,
    /// Carte à charger ; absente : celle de `--map` ou de la configuration.
    map: Option<String>,
    /// Taille de la fenêtre, en pixels.
    #[serde(default = "default_size")]
    size: (u32, u32),
    #[serde(rename = "view", default)]
    views: Vec<View>,
    #[serde(rename = "path", default)]
    paths: Vec<Route>,
}

fn default_size() -> (u32, u32) {
    SIZE
}

fn default_out() -> PathBuf {
    "captures".into()
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct View {
    name: String,
    eye: [f32; 3],
    target: [f32; 3],
    #[serde(default)]
    menu: bool,
    #[serde(flatten)]
    settings: Settings,
}

/// Réglages de rendu d'une vue ou d'un trajet ; absents : ceux du joueur.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
struct Settings {
    lighting: Option<LightingSetting>,
    shadows: Option<ShadowSetting>,
    ambient_occlusion: Option<bool>,
    relief: Option<bool>,
    sky_ambient: Option<bool>,
    lamp_shadows: Option<bool>,
    reflections: Option<ReflectionSetting>,
    sun: Option<[f32; 2]>,
    render_scale: Option<f32>,
    antialiasing: Option<bool>,
}

/// Réglages du joueur, avant ceux du plan.
type Base = (Lighting, Resolution);

impl Settings {
    fn over(&self, (base, resolution): Base) -> Base {
        let mut wanted = base;
        if let Some(level) = self.lighting {
            wanted.level = level.into();
        }
        if let Some(shadows) = self.shadows {
            wanted.shadows = shadows.into();
        }
        if let Some(relief) = self.relief {
            wanted.relief = relief;
        }
        if let Some(sky) = self.sky_ambient {
            wanted.sky = sky;
        }
        if let Some(shadows) = self.lamp_shadows {
            wanted.lamp_shadows = shadows;
        }
        if let Some(reflections) = self.reflections {
            wanted.reflections = reflections.into();
        }
        if let Some(occlusion) = self.ambient_occlusion {
            wanted.occlusion = occlusion;
        }
        if let Some([azimuth, elevation]) = self.sun {
            wanted.sun = Some(Sun { azimuth, elevation });
        }
        let resolution = Resolution {
            scale: self.render_scale.unwrap_or(resolution.scale),
            antialiasing: self.antialiasing.unwrap_or(resolution.antialiasing),
        };
        (wanted, resolution)
    }

    fn valid(&self) -> bool {
        self.sun.is_none_or(|s| s.iter().all(|a| a.is_finite()))
            && self
                .render_scale
                .is_none_or(|s| (MIN_SCALE..=1.0).contains(&s))
    }
}

/// Trajet mesuré : le héros va de point en point, puis revient.
#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Route {
    name: String,
    points: Vec<[f32; 3]>,
    speed: f32,
    #[serde(default)]
    sweep: f32,
    #[serde(default = "one")]
    laps: u32,
    #[serde(flatten)]
    settings: Settings,
}

fn one() -> u32 {
    1
}

/// Durée d'un balayage complet de la tête, en secondes.
const SWEEP_PERIOD: f32 = 3.0;

impl Route {
    fn length(&self) -> f32 {
        self.points
            .windows(2)
            .map(|p| Vec3::from(p[0]).distance(Vec3::from(p[1])))
            .sum()
    }

    fn duration(&self) -> f32 {
        2.0 * self.length() * self.laps as f32 / self.speed
    }

    /// Position des pieds et direction du regard (lacet) à `time` secondes.
    fn at(&self, time: f32) -> (Vec3, f32) {
        let length = self.length();
        let along = (time * self.speed).rem_euclid(2.0 * length);
        let (mut left, back) = if along > length {
            (2.0 * length - along, true)
        } else {
            (along, false)
        };
        let sweep = self.sweep.to_radians() * (time * std::f32::consts::TAU / SWEEP_PERIOD).sin();
        let mut place = (Vec3::from(self.points[0]), sweep);
        for pair in self.points.windows(2) {
            let (a, b) = (Vec3::from(pair[0]), Vec3::from(pair[1]));
            let step = a.distance(b);
            let walk = if back { a - b } else { b - a };
            let part = (left / step).clamp(0.0, 1.0);
            place = (a.lerp(b, part), walk.x.atan2(walk.z) + sweep);
            if left <= step {
                break;
            }
            left -= step;
        }
        place
    }
}

/// Résumé des durées d'image d'un trajet.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Summary {
    frames: usize,
    /// Images par seconde en moyenne, et sur les 1 % d'images les plus lentes.
    mean: f64,
    low: f64,
    /// Durée médiane et la plus longue, en millisecondes.
    median: f64,
    longest: f64,
}

fn summarize(frames: &[f64]) -> Option<Summary> {
    let mut sorted = frames.to_vec();
    sorted.sort_by(|a, b| b.total_cmp(a));
    let longest = *sorted.first()?;
    let slowest = &sorted[..sorted.len().div_ceil(100)];
    let rate = |times: &[f64]| times.len() as f64 / times.iter().sum::<f64>();
    Some(Summary {
        frames: sorted.len(),
        mean: rate(&sorted),
        low: rate(slowest),
        median: sorted[sorted.len() / 2] * 1000.0,
        longest: longest * 1000.0,
    })
}

impl Plan {
    pub fn map(&self) -> Option<&str> {
        self.map.as_deref()
    }

    /// Vrai si le plan mesure des trajets : aucune limite d'images alors.
    pub fn measures(&self) -> bool {
        !self.paths.is_empty()
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Lit et vérifie un plan ; `out` devient relatif au dossier du plan.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text =
            std::fs::read_to_string(path).map_err(|e| format!("{} : {e}", path.display()))?;
        let mut plan = Self::parse(&text).map_err(|e| format!("{} : {e}", path.display()))?;
        plan.out = path.parent().unwrap_or(Path::new("")).join(&plan.out);
        Ok(plan)
    }

    fn parse(text: &str) -> Result<Self, String> {
        let plan: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        if plan.views.is_empty() && plan.paths.is_empty() {
            return Err("ni vue ni trajet".into());
        }
        if !(64..=8192).contains(&plan.size.0) || !(64..=8192).contains(&plan.size.1) {
            return Err("size : de 64 à 8192 pixels".into());
        }
        for path in &plan.paths {
            let points = path.points.iter().map(|p| Vec3::from(*p));
            let steps = path
                .points
                .windows(2)
                .map(|p| Vec3::from(p[0]) != p[1].into());
            if path.points.len() < 2
                || path.laps == 0
                || !points.clone().all(|p| p.is_finite())
                || !steps.clone().all(|moves| moves)
                || !(path.speed.is_finite() && path.speed > 0.0)
                || !path.sweep.is_finite()
                || !path.settings.valid()
            {
                return Err(format!("trajet « {} » invalide", path.name));
            }
        }
        let mut names = std::collections::HashSet::new();
        for view in &plan.views {
            // Le nom devient un nom de fichier : rien qui sorte du dossier.
            let valid = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
            if view.name.is_empty() || !view.name.chars().all(valid) {
                return Err(format!(
                    "nom de vue « {} » : lettres, chiffres, - et _ seulement",
                    view.name
                ));
            }
            if !names.insert(view.name.to_lowercase()) {
                return Err(format!("deux vues nommées « {} »", view.name));
            }
            let (eye, target) = (Vec3::from(view.eye), Vec3::from(view.target));
            if !view.settings.valid() {
                return Err(format!("vue « {} » : sun invalide", view.name));
            }
            if !eye.is_finite() || !target.is_finite() || eye.distance(target) < 1e-3 {
                return Err(format!("vue « {} » : eye et target invalides", view.name));
            }
        }
        Ok(plan)
    }
}

/// Avancement : vue en cours, images restantes à attendre, capture demandée.
#[derive(Resource)]
struct Progress {
    plan: Plan,
    index: usize,
    wait: u32,
    requested: bool,
    base: Option<Base>,
    run: Option<Run>,
    route: usize,
    /// Résultats des trajets, pour [`REPORT`].
    results: Vec<String>,
}

/// Trajet en cours de mesure.
struct Run {
    started: Instant,
    last: Instant,
    frames: Vec<f64>,
}

pub struct CapturePlugin {
    pub plan: Plan,
}

impl Plugin for CapturePlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Progress {
            plan: self.plan.clone(),
            index: 0,
            wait: WARMUP,
            requested: false,
            base: None,
            run: None,
            route: 0,
            results: Vec::new(),
        })
        .add_systems(PreUpdate, travel)
        // Après `Update`, où le bac à sable place la caméra du joueur.
        .add_systems(PostUpdate, advance);
    }
}

fn advance(
    mut commands: Commands,
    mut progress: ResMut<Progress>,
    mut camera: ResMut<ModelCamera>,
    (mut lighting, mut resolution): (ResMut<Lighting>, ResMut<Resolution>),
    (pending, baked): (Res<RenderPending>, Baked),
    menu: Option<ResMut<Menu>>,
    mut exit: MessageWriter<AppExit>,
) {
    let progress = &mut *progress;
    let base = *progress.base.get_or_insert((*lighting, *resolution));
    let Some(view) = progress.plan.views.get(progress.index) else {
        return;
    };
    camera.eye = Vec3::from(view.eye);
    camera.target = Vec3::from(view.target);
    let wanted = view.settings.over(base);
    lighting.set_if_neq(wanted.0);
    resolution.set_if_neq(wanted.1);
    if let Some(mut menu) = menu
        && menu.open != view.menu
    {
        menu.open = view.menu;
    }
    if progress.requested {
        return;
    }
    // Shader en compilation ou sondes en calcul : l'image montrerait encore
    // l'ancien réglage.
    if pending.get() || baked.missing(&lighting) {
        progress.wait = progress.wait.max(SETTLE);
        return;
    }
    if progress.wait > 0 {
        progress.wait -= 1;
        return;
    }
    if progress.index == 0
        && let Err(error) = std::fs::create_dir_all(&progress.plan.out)
    {
        error!("captures : {} : {error}", progress.plan.out.display());
        exit.write(AppExit::error());
        return;
    }
    progress.requested = true;
    let path = progress.plan.out.join(format!("{}.png", view.name));
    let mut save = save_to_disk(path.clone());
    // Une ancienne image ne doit pas passer pour la nouvelle.
    let _ = std::fs::remove_file(&path);
    commands.spawn(Screenshot::primary_window()).observe(
        move |event: On<ScreenshotCaptured>,
              mut progress: ResMut<Progress>,
              mut exit: MessageWriter<AppExit>| {
            // Un échec d'écriture est dans le journal, et le fichier manque.
            save(event);
            if path.is_file() {
                info!("capture : {}", path.display());
            } else {
                error!("capture non écrite : {}", path.display());
            }
            progress.index += 1;
            progress.wait = SETTLE;
            progress.requested = false;
            if progress.index == progress.plan.views.len() {
                info!("captures terminées : {} image(s)", progress.index);
                if progress.plan.paths.is_empty() {
                    exit.write(AppExit::Success);
                }
            }
        },
    );
}

/// Texte du rapport : machine, puis une ligne par trajet mesuré.
fn report(plan: &Plan, adapter: Option<&RenderAdapter>, results: &[String]) -> String {
    let gpu = adapter.map_or("inconnu".to_owned(), |adapter| {
        let info = adapter.get_info();
        format!(
            "{} ({:?}), pilote {} {}",
            info.name, info.backend, info.driver, info.driver_info
        )
    });
    let threads = std::thread::available_parallelism().map_or(0, usize::from);
    format!(
        "Prométhée {} ({} {})\nCarte graphique : {gpu}\nProcesseur : {threads} threads\n\
         Fenêtre : {} × {}\nTrajets : {} mesurés sur {}\n\n{}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        plan.size.0,
        plan.size.1,
        results.len(),
        plan.paths.len(),
        results.join("\n")
    )
}

/// Après les vues : fait suivre chaque trajet au héros et mesure la durée des
/// images. La caméra est celle du jeu, qui suit le héros.
fn travel(
    mut progress: ResMut<Progress>,
    (mut lighting, mut resolution): (ResMut<Lighting>, ResMut<Resolution>),
    (game, input): (Option<ResMut<Game>>, Option<ResMut<Input>>),
    (adapter, pending): (Option<Res<RenderAdapter>>, Res<RenderPending>),
    baked: Baked,
    mut exit: MessageWriter<AppExit>,
) {
    let progress = &mut *progress;
    if progress.index < progress.plan.views.len() {
        return;
    }
    let Some(route) = progress.plan.paths.get(progress.route) else {
        return;
    };
    let (Some(mut game), Some(mut input)) = (game, input) else {
        error!("trajets : impossibles avec --orbit");
        exit.write(AppExit::error());
        return;
    };
    let base = *progress.base.get_or_insert((*lighting, *resolution));
    let wanted = route.settings.over(base);
    lighting.set_if_neq(wanted.0);
    resolution.set_if_neq(wanted.1);
    let now = Instant::now();
    let time = progress
        .run
        .as_ref()
        .map_or(0.0, |run| (now - run.started).as_secs_f32());
    let (feet, yaw) = route.at(time);
    let player = &mut game.local;
    // En vol : la pesanteur ne tire pas le héros entre deux images.
    player.flying = true;
    player.predicted = PlayerState::at(feet.to_array());
    player.previous = player.predicted;
    input.yaw = yaw;
    input.pitch = 0.0;
    let Some(run) = &mut progress.run else {
        if pending.get() || baked.missing(&lighting) {
            progress.wait = progress.wait.max(SETTLE);
        } else if progress.wait > 0 {
            progress.wait -= 1;
        } else {
            progress.run = Some(Run {
                started: now,
                last: now,
                frames: Vec::new(),
            });
        }
        return;
    };
    run.frames.push((now - run.last).as_secs_f64());
    run.last = now;
    if time < route.duration() {
        return;
    }
    if let Some(s) = summarize(&run.frames) {
        let line = format!(
            "trajet {} : {:.0} i/s en moyenne, {:.0} sur les 1 % d'images les plus lentes ; \
             médiane {:.2} ms, la plus longue {:.2} ms ({} images en {:.1} s)",
            route.name, s.mean, s.low, s.median, s.longest, s.frames, time
        );
        info!("{line}");
        progress.results.push(line);
        // Réécrit à chaque trajet : un essai interrompu garde ses résultats.
        let report = report(&progress.plan, adapter.as_deref(), &progress.results);
        let path = progress.plan.out.join(REPORT);
        if let Err(error) =
            std::fs::create_dir_all(&progress.plan.out).and_then(|()| std::fs::write(&path, report))
        {
            error!("rapport : {} : {error}", path.display());
        }
    }
    progress.run = None;
    progress.wait = WARMUP;
    progress.route += 1;
    if progress.route == progress.plan.paths.len() {
        info!("trajets terminés");
        exit.write(AppExit::Success);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_plan() {
        let plan = Plan::parse(
            "[[view]]\nname = \"pres\"\neye = [1, 2.5, 3]\ntarget = [0, 0, 0]\n\
             [[view]]\nname = \"loin\"\neye = [9, 2, 3]\ntarget = [0, 0, 0]\n\
             lighting = \"ultra\"\nshadows = \"off\"\nambient_occlusion = false\nsun = [90, 45.5]\n",
        )
        .unwrap();
        assert_eq!(plan.out, Path::new("captures"));
        assert_eq!(plan.views.len(), 2);
        assert_eq!(
            plan.views[1].settings.lighting,
            Some(LightingSetting::Ultra)
        );
        assert_eq!(plan.views[1].settings.shadows, Some(ShadowSetting::Off));
        assert_eq!(plan.views[1].settings.sun, Some([90.0, 45.5]));
    }

    #[test]
    fn shared_plans_are_valid_and_name_their_map() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tooling/mesures");
        let mut count = 0;
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "toml") {
                let plan = Plan::load(&path).unwrap_or_else(|e| panic!("{} : {e}", path.display()));
                assert_eq!(plan.map(), Some("practice-range"), "{}", path.display());
                count += 1;
            }
        }
        assert!(count > 0);
    }

    #[test]
    fn report_lists_every_result() {
        let plan = Plan::parse(
            "[[path]]\nname = \"a\"\npoints = [[0, 0, 0], [1, 0, 0]]\nspeed = 1\nrender_scale = 0.5\n",
        )
        .unwrap();
        let text = report(&plan, None, &["trajet a : 60 i/s".into()]);
        assert!(text.contains("1 mesurés sur 1") && text.ends_with("trajet a : 60 i/s\n"));
        let wrong = "[[path]]\nname = \"a\"\npoints = [[0, 0, 0], [1, 0, 0]]\nspeed = 1\nrender_scale = 2.0\n";
        assert!(Plan::parse(wrong).is_err());
    }

    #[test]
    fn rejects_plans_that_cannot_work() {
        let view = |name: &str, target: &str| {
            format!("[[view]]\nname = \"{name}\"\neye = [1, 2, 3]\ntarget = {target}\n")
        };
        assert!(Plan::parse("view = []").is_err());
        assert!(Plan::parse(&view("../dehors", "[0, 0, 0]")).is_err());
        assert!(Plan::parse(&view("a", "[1, 2, 3]")).is_err());
        assert!(Plan::parse(&(view("a", "[0, 0, 0]") + &view("A", "[0, 0, 0]"))).is_err());
        assert!(Plan::parse(&(view("a", "[0, 0, 0]") + "inconnu = 1\n")).is_err());
    }

    #[test]
    fn a_route_goes_there_and_back() {
        let plan = Plan::parse(
            "[[path]]\nname = \"course\"\npoints = [[0, 0, 0], [0, 0, 10], [10, 0, 10]]\n\
             speed = 5\nlaps = 2\nshadows = \"low\"\n",
        )
        .unwrap();
        let route = &plan.paths[0];
        assert_eq!(route.settings.shadows, Some(ShadowSetting::Low));
        assert!((route.duration() - 16.0).abs() < 1e-4);
        let near = |time: f32, x: f32, z: f32, yaw: f32| {
            let (feet, seen) = route.at(time);
            assert!(
                feet.distance(Vec3::new(x, 0.0, z)) < 1e-3,
                "{time} s : {feet}"
            );
            assert!((seen - yaw).abs() < 1e-3, "{time} s : {seen}");
        };
        let quarter = std::f32::consts::FRAC_PI_2;
        near(1.0, 0.0, 5.0, 0.0);
        near(3.0, 5.0, 10.0, quarter);
        near(5.0, 5.0, 10.0, -quarter);
        near(9.0, 0.0, 5.0, 0.0);
        assert!(Plan::parse("[[path]]\nname = \"x\"\npoints = [[0, 0, 0]]\nspeed = 5\n").is_err());
        assert!(
            Plan::parse("[[path]]\nname = \"x\"\npoints = [[0, 0, 0], [1, 0, 0]]\nspeed = 0\n")
                .is_err()
        );
    }

    #[test]
    fn summary_separates_the_slowest_frames() {
        let mut frames = vec![0.002; 198];
        frames.extend([0.010, 0.030]);
        let s = summarize(&frames).unwrap();
        assert_eq!(s.frames, 200);
        assert!((s.low - 50.0).abs() < 1e-6, "{s:?}");
        assert!((s.median - 2.0).abs() < 1e-9 && (s.longest - 30.0).abs() < 1e-9);
        assert_eq!(summarize(&[]), None);
    }
}
