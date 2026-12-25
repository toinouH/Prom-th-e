// SPDX-License-Identifier: MIT
//! Bac à sable : le joueur pilote son héros.
//!
//! - **Entrées** : ZQSD (WASD en QWERTY : touches physiques), espace pour
//!   sauter, souris pour regarder une fois le curseur capturé (clic gauche ;
//!   Échap le libère), molette pour la distance de la caméra.
//! - **Prédiction et réconciliation** : `client_game::LocalPlayer`, nourri
//!   ici à chaque pas de simulation ; les commandes partent au serveur.
//! - **Caméra** à la troisième personne, derrière le héros.

use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll, MouseScrollUnit};
use bevy::math::Vec3;
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
use client_game::local::SMOOTHING;
use client_game::{Flight, PlayerInput, shown_position};
use client_net::game::{Command, PlayerState};
use client_render::ModelCamera;
use promethee_sim::MAX_PITCH;

use crate::sim::{Game, SimulationSet};

/// Radians par pixel de souris.
pub const MOUSE_SENSITIVITY: f32 = 0.0025;
/// Hauteur des yeux visés par la caméra.
pub const EYE_HEIGHT: f32 = 1.5;

/// Entrées du joueur, mises à jour à chaque image.
#[derive(Resource, Debug, Default, Deref, DerefMut)]
pub struct Input(pub PlayerInput);

/// Commandes à envoyer au serveur (vidées par le plugin réseau).
#[derive(Resource, Debug, Default)]
pub struct CommandOutbox(pub Vec<Command>);

/// Géométrie de collision de la carte affichée et son point d'apparition.
///
/// Hors ligne, le joueur s'y déplace tout de suite. En ligne, seulement si
/// le serveur annonce la même géométrie (même empreinte) : sinon il simule
/// sur un sol plat, et la carte est décalée de `flat_offset` pour s'y
/// aligner.
#[derive(Resource, Clone)]
pub struct MapWorld {
    pub mesh: std::sync::Arc<promethee_sim::collision::CollisionMesh>,
    pub spawn: [f32; 3],
    /// Empreinte de `mesh` ([`promethee_sim::collision::CollisionMesh::checksum`]).
    pub checksum: u64,
    /// Décalage vertical de la carte face à un serveur à sol plat.
    pub flat_offset: f32,
    pub online: bool,
}

pub struct SandboxPlugin;

impl Plugin for SandboxPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Input>()
            .init_resource::<CommandOutbox>()
            .init_resource::<Game>()
            .add_systems(Startup, enter_world)
            .add_systems(
                Update,
                (
                    inspect_map,
                    tune_decals,
                    tune_translucency,
                    tune_lighting,
                    tune_resolution,
                ),
            )
            .add_systems(Update, (capture_cursor, read_input, follow_camera).chain())
            .add_systems(FixedUpdate, predict.after(SimulationSet::Events))
            // Hors ligne, personne ne prend les commandes : on les jette.
            .add_systems(Last, |mut outbox: ResMut<CommandOutbox>| outbox.0.clear());
    }
}

/// F2 / F3 : baisse ou relève l'avancée des décalques vers l'œil (pour
/// qu'ils ne s'enfoncent pas dans le sol), par pas de 1 cm, et l'écrit dans
/// le journal.
fn tune_decals(keys: Res<ButtonInput<KeyCode>>, mut lift: ResMut<client_render::DecalLift>) {
    let step = match (
        keys.just_pressed(KeyCode::F2),
        keys.just_pressed(KeyCode::F3),
    ) {
        (true, false) => -0.01,
        (false, true) => 0.01,
        _ => return,
    };
    lift.0 = (lift.0 + step).clamp(0.0, 0.5);
    info!(
        "décalques : avancés de {:.0} cm vers l'œil (F2 / F3)",
        lift.0 * 100.0
    );
}

/// F4 / F5 : baisse ou relève l'opacité des surfaces translucides (vitres,
/// voiles), à la place de celle de leur matériau, par pas de 0,05 ; écrit
/// la valeur dans le journal.
fn tune_translucency(
    keys: Res<ButtonInput<KeyCode>>,
    mut opacity: ResMut<client_render::TranslucentOpacity>,
) {
    let step = match (
        keys.just_pressed(KeyCode::F4),
        keys.just_pressed(KeyCode::F5),
    ) {
        (true, false) => -0.05,
        (false, true) => 0.05,
        _ => return,
    };
    let next = (opacity.0.unwrap_or(0.35) + step).clamp(0.05, 1.0);
    opacity.0 = Some(next);
    info!("surfaces translucides : opacité {next:.2} (F4 / F5)");
}

/// Réglages d'éclairage en jeu, écrits dans le journal :
/// - F6 : occlusion ambiante activée ou non ;
/// - F7 : niveau d'éclairage suivant ;
/// - F8 / F9 : intensité des lumières de la carte ÷ ou × 1,25 ;
/// - F10 : qualité des ombres suivante ;
/// - N : relief des surfaces activé ou non ;
/// - B : reflets, niveau suivant (coupés, simple, moyen) ;
/// - [ / ] : soleil tourné de 15° (azimut), avec Maj : hauteur ± 5°.
fn tune_lighting(keys: Res<ButtonInput<KeyCode>>, mut lighting: ResMut<client_render::Lighting>) {
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    if keys.just_pressed(KeyCode::F6) {
        lighting.occlusion = !lighting.occlusion;
        info!(
            "occlusion ambiante : {} (F6)",
            if lighting.occlusion {
                "activée"
            } else {
                "désactivée"
            }
        );
    }
    if keys.just_pressed(KeyCode::KeyN) {
        lighting.relief = !lighting.relief;
        info!(
            "relief des surfaces : {} (N)",
            if lighting.relief {
                "activé"
            } else {
                "désactivé"
            }
        );
    }
    if keys.just_pressed(KeyCode::KeyB) {
        lighting.reflections = lighting.reflections.next();
        info!("reflets : {:?} (B)", lighting.reflections);
    }
    if keys.just_pressed(KeyCode::F7) {
        lighting.level = lighting.level.next();
        info!("éclairage : {} (F7)", lighting.level.name());
    }
    let scale = match (
        keys.just_pressed(KeyCode::F8),
        keys.just_pressed(KeyCode::F9),
    ) {
        (true, false) => Some(1.0 / 1.25),
        (false, true) => Some(1.25),
        _ => None,
    };
    if let Some(factor) = scale {
        lighting.light_scale = (lighting.light_scale * factor).clamp(0.01, 100.0);
        info!(
            "lumières de la carte : intensité × {:.2} (F8 / F9)",
            lighting.light_scale
        );
    }
    if keys.just_pressed(KeyCode::F10) {
        lighting.shadows = lighting.shadows.next();
        info!("ombres du soleil : {} (F10)", lighting.shadows.name());
    }
    let turn = match (
        keys.just_pressed(KeyCode::BracketLeft),
        keys.just_pressed(KeyCode::BracketRight),
    ) {
        (true, false) => -1.0,
        (false, true) => 1.0,
        _ => return,
    };
    let Some(sun) = lighting.sun.as_mut() else {
        return;
    };
    if shift {
        sun.elevation = (sun.elevation + turn * 5.0).clamp(5.0, 90.0);
    } else {
        sun.azimuth = (sun.azimuth + turn * 15.0).rem_euclid(360.0);
    }
    info!(
        "soleil : azimut {:.0}°, hauteur {:.0}° ([ / ], Maj pour la hauteur)",
        sun.azimuth, sun.elevation
    );
}

/// Pixels dessinés, écrits dans le journal :
/// - F11 : résolution de rendu suivante (100, 75, 67 ou 50 %) ;
/// - F12 : lissage des bords activé ou non.
fn tune_resolution(
    keys: Res<ButtonInput<KeyCode>>,
    mut resolution: ResMut<client_render::Resolution>,
) {
    if keys.just_pressed(KeyCode::F11) {
        let steps = [1.0, 0.75, 0.67, 0.5];
        let next = steps.iter().find(|step| **step < resolution.scale - 0.001);
        resolution.scale = *next.unwrap_or(&steps[0]);
        info!(
            "résolution de rendu : {:.0} % (F11)",
            resolution.scale * 100.0
        );
    }
    if keys.just_pressed(KeyCode::F12) {
        resolution.antialiasing = !resolution.antialiasing;
        info!(
            "lissage des bords : {} (F12)",
            if resolution.antialiasing {
                "activé"
            } else {
                "désactivé"
            }
        );
    }
}

/// F1 : écrit dans le journal la partie de la carte visée par la caméra
/// (modèle, matériau, shader, texture), pour identifier un défaut à l'écran.
fn inspect_map(
    keys: Res<ButtonInput<KeyCode>>,
    camera: Res<ModelCamera>,
    map: Option<Res<crate::sim::MapScene>>,
) {
    if !keys.just_pressed(KeyCode::F1) {
        return;
    }
    let Some(map) = map else {
        info!("inspection : pas de carte affichée");
        return;
    };
    match map.pick(camera.eye, camera.target - camera.eye) {
        Some(pick) => info!("inspection (F1) : {}", map.describe(&pick)),
        None => info!("inspection (F1) : rien dans la visée"),
    }
    // À recopier dans un plan de `--captures`.
    let short = |v: Vec3| v.to_array().map(|c| (c * 100.0).round() / 100.0);
    info!(
        "vue (F1) : eye = {:?}, target = {:?}",
        short(camera.eye),
        short(camera.target)
    );
}

/// Sur une carte avec collision : le joueur apparaît sur son sol et s'y
/// déplace.
fn enter_world(world: Option<Res<MapWorld>>, mut game: ResMut<Game>) {
    let Some(world) = world else {
        return;
    };
    let player = &mut game.local;
    if world.online {
        // En ligne : le serveur place le joueur ; la géométrie n'est prise
        // que s'il annonce la même (voir sim::apply_game_events).
        player.online = true;
        return;
    }
    let start = PlayerState::at(world.spawn);
    player.predicted = start;
    player.previous = start;
    player.world = Some(world.mesh.clone());
}

fn capture_cursor(
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut input: ResMut<Input>,
    mut cursors: Query<&mut CursorOptions, With<PrimaryWindow>>,
) {
    let grab = buttons.just_pressed(MouseButton::Left) && !input.captured;
    let release = keys.just_pressed(KeyCode::Escape) && input.captured;
    if !grab && !release {
        return;
    }
    input.captured = grab;
    for mut cursor in &mut cursors {
        cursor.grab_mode = if grab {
            CursorGrabMode::Locked
        } else {
            CursorGrabMode::None
        };
        cursor.visible = !grab;
    }
}

/// Délai maximal entre deux appuis sur Espace pour un double appui (s).
const DOUBLE_TAP: f64 = 0.3;

fn read_input(
    time: Res<Time>,
    mut last_space: Local<f64>,
    keys: Res<ButtonInput<KeyCode>>,
    motion: Res<AccumulatedMouseMotion>,
    mut input: ResMut<Input>,
) {
    let axis = |positive: KeyCode, negative: KeyCode| -> i8 {
        match (keys.pressed(positive), keys.pressed(negative)) {
            (true, false) => 127,
            (false, true) => -127,
            _ => 0,
        }
    };
    // Touches physiques : Z/Q/S/D en AZERTY, W/A/S/D en QWERTY.
    input.forward = axis(KeyCode::KeyW, KeyCode::KeyS);
    input.right = axis(KeyCode::KeyD, KeyCode::KeyA);
    input.jump = keys.pressed(KeyCode::Space);
    input.descend = keys.pressed(KeyCode::ShiftLeft);
    // Double appui sur Espace en moins de 0,3 s : bascule le vol (lu puis
    // remis à zéro par la prédiction).
    if keys.just_pressed(KeyCode::Space) {
        let now = time.elapsed_secs_f64();
        input.toggle_fly = now - *last_space < DOUBLE_TAP;
        *last_space = if input.toggle_fly {
            f64::NEG_INFINITY
        } else {
            now
        };
    }
    if input.captured {
        input.yaw = (input.yaw - motion.delta.x * MOUSE_SENSITIVITY) % std::f32::consts::TAU;
        input.pitch =
            (input.pitch - motion.delta.y * MOUSE_SENSITIVITY).clamp(-MAX_PITCH, MAX_PITCH);
    }
}

fn predict(
    time: Res<Time>,
    mut input: ResMut<Input>,
    mut game: ResMut<Game>,
    mut outbox: ResMut<CommandOutbox>,
) {
    let (command, flight): (Command, _) = game.local.predict_with(&input, time.delta_secs());
    match flight {
        Some(Flight::Started) => info!("vol activé"),
        Some(Flight::Stopped) => info!("vol désactivé"),
        Some(Flight::Landed) => info!("vol terminé : posé au sol"),
        None => {}
    }
    input.toggle_fly = false;
    outbox.0.push(command);
}

fn follow_camera(
    time: Res<Time>,
    fixed: Res<Time<Fixed>>,
    scroll: Res<AccumulatedMouseScroll>,
    input: Res<Input>,
    mut game: ResMut<Game>,
    mut camera: ResMut<ModelCamera>,
    mut distance: Local<Option<f32>>,
) {
    let notches = match scroll.unit {
        MouseScrollUnit::Line => scroll.delta.y,
        MouseScrollUnit::Pixel => scroll.delta.y / 40.0,
    };
    let distance = distance.get_or_insert(4.0);
    *distance = (*distance * 0.9f32.powf(notches)).clamp(1.5, 15.0);

    let player = &mut game.local;
    // Résorption de l'écart de correction.
    let decay = (-SMOOTHING * time.delta_secs()).exp();
    player.correction *= decay;

    let position = shown_position(player, fixed.overstep_fraction());
    let target = position + Vec3::Y * EYE_HEIGHT;
    let (sin_yaw, cos_yaw) = input.yaw.sin_cos();
    let (sin_pitch, cos_pitch) = input.pitch.sin_cos();
    let look = Vec3::new(sin_yaw * cos_pitch, sin_pitch, cos_yaw * cos_pitch);
    // Recul de la caméra, raccourci si un mur ou un plafond s'interpose
    // (avec la géométrie de la carte), sinon gardé au-dessus des pieds.
    let mut reach = *distance;
    if let Some(world) = &player.world
        && let Some(hit) = world.raycast(target.to_array(), (-look).to_array(), *distance)
    {
        reach = (hit.distance - CAMERA_MARGIN).max(0.1);
    }
    let mut eye = target - look * reach;
    if player.world.is_none() {
        eye.y = eye.y.max(position.y + 0.2);
    }
    let next = ModelCamera {
        eye,
        target,
        fov_y: 70f32.to_radians(),
        near: 0.05,
        far: 2000.0,
    };
    if *camera != next {
        *camera = next;
    }
}

/// Distance gardée entre la caméra et un mur qui la raccourcit.
const CAMERA_MARGIN: f32 = 0.2;
