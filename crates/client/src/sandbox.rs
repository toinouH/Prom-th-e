// SPDX-License-Identifier: MIT
//! Bac à sable : le joueur pilote son héros.
//!
//! - **Entrées** : ZQSD (WASD en QWERTY : touches physiques), espace pour
//!   sauter, souris pour regarder une fois le curseur capturé (clic gauche ;
//!   Échap le libère et ouvre le menu), molette pour la distance de la caméra.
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

use crate::menu::Menu;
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
        app.add_plugins(crate::menu::MenuPlugin)
            .init_resource::<Input>()
            .init_resource::<CommandOutbox>()
            .init_resource::<Game>()
            .add_systems(Startup, enter_world)
            .add_systems(Update, (inspect_map, tune_decals, tune_translucency))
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

/// Clic : prend la souris. C'est le menu (Échap) qui la libère.
fn capture_cursor(
    buttons: Res<ButtonInput<MouseButton>>,
    menu: Res<Menu>,
    mut input: ResMut<Input>,
    mut cursors: Query<&mut CursorOptions, With<PrimaryWindow>>,
) {
    if buttons.just_pressed(MouseButton::Left) && !input.captured && !menu.open {
        set_captured(true, &mut input, &mut cursors);
    }
}

/// Prend la souris pour regarder, ou la rend.
pub fn set_captured(
    captured: bool,
    input: &mut Input,
    cursors: &mut Query<&mut CursorOptions, With<PrimaryWindow>>,
) {
    input.captured = captured;
    for mut cursor in cursors {
        cursor.grab_mode = if captured {
            CursorGrabMode::Locked
        } else {
            CursorGrabMode::None
        };
        cursor.visible = !captured;
    }
}

/// Délai maximal entre deux appuis sur Espace pour un double appui (s).
const DOUBLE_TAP: f64 = 0.3;

fn read_input(
    time: Res<Time>,
    mut last_space: Local<f64>,
    keys: Res<ButtonInput<KeyCode>>,
    motion: Res<AccumulatedMouseMotion>,
    menu: Res<Menu>,
    mut input: ResMut<Input>,
) {
    if menu.open {
        // Le clavier est au menu : le héros s'arrête, le regard reste.
        input.0 = PlayerInput {
            yaw: input.yaw,
            pitch: input.pitch,
            ..default()
        };
        return;
    }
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
    (input, menu): (Res<Input>, Res<Menu>),
    mut game: ResMut<Game>,
    mut camera: ResMut<ModelCamera>,
    mut distance: Local<Option<f32>>,
) {
    let notches = match scroll.unit {
        MouseScrollUnit::Line => scroll.delta.y,
        MouseScrollUnit::Pixel => scroll.delta.y / 40.0,
    };
    let distance = distance.get_or_insert(4.0);
    // Menu ouvert, la molette fait défiler le menu.
    let notches = if menu.open { 0.0 } else { notches };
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
