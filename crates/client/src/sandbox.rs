// SPDX-License-Identifier: MIT
//! Bac à sable : le joueur pilote son héros.
//!
//! - **Entrées** : ZQSD (WASD en QWERTY : touches physiques), espace pour
//!   sauter, Ctrl gauche pour s'accroupir, souris pour regarder une fois le curseur capturé (clic gauche ;
//!   Échap le libère et ouvre le menu), molette pour la distance de la caméra.
//! - **Prédiction et réconciliation** : `client_game::LocalPlayer`, nourri
//!   ici à chaque pas de simulation ; les commandes partent au serveur.
//! - **Caméra** à la première personne ; la molette ou V passe derrière le héros.
//! - **Tir** : clic gauche une fois la souris prise, R pour recharger, clic droit
//!   et Maj pour les capacités du héros.

use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll, MouseScrollUnit};
use bevy::math::Vec3;
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
use client_game::local::SMOOTHING;
use client_game::{Flight, PlayerInput, shown_crouch, shown_position};
use client_net::game::{Command, PlayerState};
use client_render::ModelCamera;
use promethee_sim::MAX_PITCH;
use promethee_sim::abilities::Abilities;
use promethee_sim::collision::flags;

use crate::combat::{Combat, Offline};
use crate::menu::Menu;
use crate::sim::{Game, GameInbox, SimulationSet};

/// Radians par pixel de souris.
pub const MOUSE_SENSITIVITY: f32 = 0.0025;
/// Recul de la caméra derrière le héros : au plus près, au plus loin et à la
/// sortie de la première personne.
const NEAREST: f32 = 1.5;
const FARTHEST: f32 = 15.0;

/// Entrées du joueur, mises à jour à chaque image.
#[derive(Resource, Debug, Default, Deref, DerefMut)]
pub struct Input {
    #[deref]
    pub state: PlayerInput,
    /// Un pas de simulation a lu le tir et le rechargement : une touche
    /// relâchée peut les effacer. (Un clic plus court qu'un pas compte.)
    read: bool,
}

/// Recul de la caméra derrière le héros, en mètres ; 0 : première personne.
#[derive(Resource, Debug, Default)]
pub struct View {
    pub distance: f32,
    /// Décalage vers l'épaule droite, pour voir ce que l'on vise ; 0 dans
    /// les mesures, comparables d'une version à l'autre.
    pub shoulder: f32,
}

impl View {
    pub fn first_person(&self) -> bool {
        self.distance == 0.0
    }

    /// Touche V : d'une vue à l'autre.
    fn toggle(&mut self) {
        self.distance = if self.first_person() { 4.0 } else { 0.0 };
    }

    /// La molette : du regard du héros à loin derrière lui, et retour.
    fn scroll(&mut self, notches: f32) {
        if notches == 0.0 {
            return;
        }
        self.distance = if self.first_person() {
            if notches < 0.0 { NEAREST } else { 0.0 }
        } else {
            let next = self.distance * 0.9f32.powf(notches);
            if next < NEAREST {
                0.0
            } else {
                next.min(FARTHEST)
            }
        };
    }
}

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
    /// Vers où l'on regarde en arrivant.
    pub yaw: f32,
    /// Robots de la carte, si elle dit où ils sont.
    pub range: Option<std::sync::Arc<promethee_kits::range::RangeFile>>,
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
            .init_resource::<View>()
            .init_resource::<Combat>()
            .init_resource::<CommandOutbox>()
            .init_resource::<Game>()
            .add_systems(Startup, enter_world)
            .add_systems(Update, (inspect_map, tune_decals, tune_translucency))
            .add_systems(
                Update,
                (capture_cursor, read_input, follow_camera)
                    .chain()
                    .in_set(SimulationSet::Camera),
            )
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
fn enter_world(
    world: Option<Res<MapWorld>>,
    offline: Option<ResMut<Offline>>,
    mut game: ResMut<Game>,
    mut input: ResMut<Input>,
) {
    let player = &mut game.local;
    if let Some(mut offline) = offline {
        player.weapon = Some(offline.enter(&player.kit, world.as_deref()));
        player.abilities = Abilities::full(&player.kit);
    }
    let Some(world) = world else {
        return;
    };
    if world.online {
        // En ligne : le serveur place le joueur ; la géométrie n'est prise
        // que s'il annonce la même (voir sim::apply_game_events).
        player.online = true;
        return;
    }
    let start = PlayerState {
        yaw: world.yaw,
        ..PlayerState::at(world.spawn)
    };
    input.yaw = world.yaw;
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

/// Pour les mesures : ce que le jeu fait sans le joueur.
#[derive(Resource, Clone, Copy, Debug, Default)]
pub struct Autopilot {
    /// Vitesse à laquelle la caméra tourne (`--turn`), en rad/s.
    pub turn: f32,
    /// Le héros court, saute, tire et se sert de ses capacités (`--play`).
    pub play: bool,
}

impl Autopilot {
    /// Les mêmes gestes à chaque essai, au même moment.
    fn drive(self, now: f64, input: &mut PlayerInput) {
        let during = |period: f64, length: f64| now % period < length;
        input.forward = 127;
        input.right = if during(4.0, 2.0) { 60 } else { -60 };
        input.fire = during(3.0, 2.2);
        input.jump = during(3.7, 0.1);
        input.ability_1 = during(5.0, 1.2);
        input.ability_2 = during(11.0, 0.1);
        input.rockets = during(7.0, 0.05);
        input.ultimate = during(13.0, 0.1);
    }
}

fn read_input(
    time: Res<Time>,
    mut last_space: Local<f64>,
    (keys, buttons): (Res<ButtonInput<KeyCode>>, Res<ButtonInput<MouseButton>>),
    motion: Res<AccumulatedMouseMotion>,
    (menu, autopilot): (Res<Menu>, Res<Autopilot>),
    mut input: ResMut<Input>,
    (mut was_captured, mut trigger): (Local<bool>, Local<bool>),
) {
    // Le clic qui prend la souris ne tire pas.
    if !buttons.pressed(MouseButton::Left) || !input.captured {
        *trigger = false;
    }
    if buttons.just_pressed(MouseButton::Left) && *was_captured && input.captured {
        *trigger = true;
        input.fire = true;
        input.read = false;
    }
    *was_captured = input.captured;
    if menu.open {
        // Le clavier est au menu : le héros s'arrête, le regard reste.
        input.state = PlayerInput {
            yaw: input.yaw,
            pitch: input.pitch,
            ..default()
        };
        return;
    }
    if keys.just_pressed(KeyCode::KeyR) {
        input.reload = true;
        input.read = false;
    }
    if buttons.just_pressed(MouseButton::Right) && input.captured {
        input.rockets = true;
        input.read = false;
    }
    if input.read {
        input.rockets = false;
        input.fire = *trigger;
        input.reload = false;
    } else {
        input.fire |= *trigger;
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
    // Maj : première capacité, ou descendre en vol.
    input.descend = keys.pressed(KeyCode::ShiftLeft);
    input.ability_1 = input.descend;
    input.ability_2 = keys.pressed(KeyCode::KeyE);
    input.ultimate = keys.pressed(KeyCode::KeyQ);
    input.crouch = keys.pressed(KeyCode::ControlLeft);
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
    if autopilot.play {
        autopilot.drive(time.elapsed_secs_f64(), &mut input.state);
    }
    input.yaw = (input.yaw + autopilot.turn * time.delta_secs()) % std::f32::consts::TAU;
    if input.captured {
        input.yaw = (input.yaw - motion.delta.x * MOUSE_SENSITIVITY) % std::f32::consts::TAU;
        input.pitch =
            (input.pitch - motion.delta.y * MOUSE_SENSITIVITY).clamp(-MAX_PITCH, MAX_PITCH);
    }
}

fn predict(
    (time, real): (Res<Time>, Res<Time<Real>>),
    mut input: ResMut<Input>,
    mut game: ResMut<Game>,
    mut outbox: ResMut<CommandOutbox>,
    mut combat: ResMut<Combat>,
    offline: Option<ResMut<Offline>>,
    mut inbox: ResMut<GameInbox>,
) {
    let (now, dt) = (real.elapsed_secs_f64(), time.delta_secs());
    input.seen = game.seen_at(now);
    let from = Vec3::from(game.local.predicted.position);
    let done = game.local.predict(&input, dt);
    match done.flight {
        Some(Flight::Started) => info!("vol activé"),
        Some(Flight::Stopped) => info!("vol désactivé"),
        Some(Flight::Landed) => info!("vol terminé : posé au sol"),
        None => {}
    }
    input.toggle_fly = false;
    input.read = true;
    let state = game.local.predicted;
    if done.fired.bullet {
        combat.fired(&state, &game, now);
    }
    let kit = game.local.kit.clone();
    if done.fired.ability != 0 {
        let (right, forward) = (done.command.right, done.command.forward);
        let toward = Vec3::new(-f32::from(right), 0.0, f32::from(forward));
        let path = [from, Vec3::from(state.position)];
        combat.used(&kit, done.fired.ability, toward, path, now);
    }
    if let Some(rockets) = kit.rockets.as_ref().filter(|_| done.fired.rocket) {
        combat.launched(&state, rockets, &game, now);
    }
    let ultimate = kit.ultimate.as_ref().filter(|_| done.fired.ultimate);
    if ultimate.is_some() {
        combat.unleashed(now);
    }
    if let Some(bomb) = ultimate.and_then(|ultimate| ultimate.effect.bomb()) {
        combat.thrown(&state, bomb, &game, now);
    }
    if let Some(mut offline) = offline {
        let world = game.local.world.as_deref();
        let abilities = game.local.abilities;
        let step = offline.step((&kit, &abilities, &state, &done), dt, world, &mut inbox.0);
        game.local.abilities.earn(&kit, step.earned);
        game.local.abilities.state.hurt = step.hurt;
        if step.back {
            let home = offline.home;
            input.yaw = home.yaw;
            game.local.respawn(home);
        }
    }
    outbox.0.push(done.command);
}

fn follow_camera(
    (time, fixed): (Res<Time>, Res<Time<Fixed>>),
    (scroll, keys): (Res<AccumulatedMouseScroll>, Res<ButtonInput<KeyCode>>),
    (input, menu): (Res<Input>, Res<Menu>),
    mut game: ResMut<Game>,
    mut camera: ResMut<ModelCamera>,
    mut view: ResMut<View>,
    // Inverse de la distance visée, lissé.
    mut focus: Local<f32>,
) {
    let notches = match scroll.unit {
        MouseScrollUnit::Line => scroll.delta.y,
        MouseScrollUnit::Pixel => scroll.delta.y / 40.0,
    };
    // Menu ouvert, la molette fait défiler le menu.
    if !menu.open {
        view.scroll(notches);
        if keys.just_pressed(KeyCode::KeyV) {
            view.toggle();
        }
    }
    let distance = view.distance;

    let player = &mut game.local;
    // Résorption de l'écart de correction.
    let decay = (-SMOOTHING * time.delta_secs()).exp();
    player.correction *= decay;

    let position = shown_position(player, fixed.overstep_fraction());
    let crouch = shown_crouch(player, fixed.overstep_fraction());
    let mut target = position + Vec3::Y * player.kit.mover.eye_height(crouch);
    let (sin_yaw, cos_yaw) = input.yaw.sin_cos();
    let (sin_pitch, cos_pitch) = input.pitch.sin_cos();
    let look = Vec3::new(sin_yaw * cos_pitch, sin_pitch, cos_yaw * cos_pitch);
    // Recul de la caméra, raccourci si un mur ou un plafond s'interpose
    // (avec la géométrie de la carte), sinon gardé au-dessus des pieds.
    let clear = |from: Vec3, direction: Vec3, length: f32| {
        let world = player.world.as_ref();
        world
            .and_then(|world| world.raycast(from.to_array(), direction.to_array(), length))
            .map_or(length, |hit| (hit.distance - CAMERA_MARGIN).max(0.1))
    };
    let mut from = target;
    if view.shoulder > 0.0 && !view.first_person() {
        let right = Vec3::new(-cos_yaw, 0.0, sin_yaw);
        from += right * clear(target, right, view.shoulder);
        // La caméra vise le point que toucherait une balle : le réticule
        // reste juste malgré le décalage.
        let aimed = player.world.as_ref().and_then(|world| {
            world.raycast_past(
                target.to_array(),
                look.to_array(),
                200.0,
                flags::PLAYER_ONLY,
            )
        });
        let aimed = aimed.map_or(200.0, |hit| hit.distance.max(3.0));
        let ease = 1.0 - (-SMOOTHING * time.delta_secs()).exp();
        *focus += (1.0 / aimed - *focus) * ease;
        target += look / focus.max(1.0 / 200.0);
    }
    let mut eye = from - look * clear(from, -look, distance);
    if view.first_person() {
        (eye, target) = (target, target + look);
    } else if player.world.is_none() {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wheel_goes_in_and_out_of_the_first_person() {
        let mut view = View::default();
        view.scroll(1.0);
        assert!(view.first_person());
        view.scroll(-1.0);
        assert_eq!(view.distance, NEAREST);
        for _ in 0..100 {
            view.scroll(-1.0);
        }
        assert_eq!(view.distance, FARTHEST);
        for _ in 0..100 {
            view.scroll(1.0);
        }
        assert!(view.first_person());
        view.toggle();
        assert!(!view.first_person());
        view.toggle();
        assert!(view.first_person());
    }
}
