// SPDX-License-Identifier: MIT
//! Mode capture (`--captures <plan.toml>`) : place la caméra à des endroits
//! choisis, enregistre une image PNG de chacun, puis quitte.
//!
//! Sert à comparer le rendu d'une version à l'autre sans jouer. Le plan :
//!
//! ```toml
//! out = "captures"          # dossier des images, relatif au plan
//!
//! [[view]]
//! name = "pilier"           # nom du fichier : pilier.png
//! eye = [12.0, 3.0, -4.0]   # comme dans la ligne « vue » écrite par F1
//! target = [10.0, 2.0, 0.0]
//! lighting = "high"         # facultatif, comme dans [graphics]
//! shadows = "off"           # facultatif
//! ambient_occlusion = true  # facultatif
//! sun = [30.0, 50.0]        # facultatif : azimut et hauteur, en degrés
//! ```
//!
//! Les images viennent de la carte du joueur : à garder chez lui, jamais dans
//! le dépôt.

use std::path::{Path, PathBuf};

use bevy::app::AppExit;
use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured, save_to_disk};
use client_render::{Lighting, ModelCamera, Sun};
use serde::Deserialize;

use crate::config::{LightingSetting, ShadowSetting};

/// Taille de la fenêtre, donc des images, en pixels.
pub const SIZE: (u32, u32) = (1600, 900);
/// Images d'attente avant la première vue (envoi de la carte, pipelines).
const WARMUP: u32 = 120;
/// Images d'attente entre un changement de vue et sa capture.
const SETTLE: u32 = 10;

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    #[serde(default = "default_out")]
    out: PathBuf,
    #[serde(rename = "view")]
    views: Vec<View>,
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
    lighting: Option<LightingSetting>,
    shadows: Option<ShadowSetting>,
    ambient_occlusion: Option<bool>,
    sun: Option<[f32; 2]>,
}

impl Plan {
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
        if plan.views.is_empty() {
            return Err("aucune vue".into());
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
            if view.sun.is_some_and(|s| !s.iter().all(|a| a.is_finite())) {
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
    base: Option<Lighting>,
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
        })
        // Après `Update`, où le bac à sable place la caméra du joueur.
        .add_systems(PostUpdate, advance);
    }
}

fn advance(
    mut commands: Commands,
    mut progress: ResMut<Progress>,
    mut camera: ResMut<ModelCamera>,
    mut lighting: ResMut<Lighting>,
    mut exit: MessageWriter<AppExit>,
) {
    let progress = &mut *progress;
    let base = *progress.base.get_or_insert(*lighting);
    let Some(view) = progress.plan.views.get(progress.index) else {
        return;
    };
    camera.eye = Vec3::from(view.eye);
    camera.target = Vec3::from(view.target);
    let mut wanted = base;
    if let Some(level) = view.lighting {
        wanted.level = level.into();
    }
    if let Some(shadows) = view.shadows {
        wanted.shadows = shadows.into();
    }
    if let Some(occlusion) = view.ambient_occlusion {
        wanted.occlusion = occlusion;
    }
    if let Some([azimuth, elevation]) = view.sun {
        wanted.sun = Some(Sun { azimuth, elevation });
    }
    lighting.set_if_neq(wanted);
    if progress.requested {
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
                exit.write(AppExit::Success);
            }
        },
    );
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
        assert_eq!(plan.views[1].lighting, Some(LightingSetting::Ultra));
        assert_eq!(plan.views[1].shadows, Some(ShadowSetting::Off));
        assert_eq!(plan.views[1].sun, Some([90.0, 45.5]));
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
}
