// SPDX-License-Identifier: MIT
//! Bac à sable : le joueur pilote son héros.
//!
//! - **Entrées** : ZQSD (WASD en QWERTY : touches physiques), espace pour
//!   sauter, souris pour regarder une fois le curseur capturé (clic gauche ;
//!   Échap le libère), molette pour la distance de la caméra.
//! - **Prédiction** : à chaque pas de simulation, une commande est construite,
//!   appliquée tout de suite avec `promethee_sim::step` (la même fonction que
//!   le serveur) et envoyée au serveur.
//! - **Réconciliation** : quand le serveur dit « j'ai traité jusqu'à la
//!   commande N, tu es ici », on compare avec notre prédiction pour N ; en cas
//!   d'écart, on repart de l'état du serveur et on rejoue les commandes
//!   suivantes (au plus [`MAX_REPLAY`]). L'écart affiché est résorbé en douceur.
//! - **Hors ligne**, la prédiction fait foi.
//! - **Caméra** à la troisième personne, derrière le héros.

use std::collections::VecDeque;

use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll, MouseScrollUnit};
use bevy::math::Vec3;
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
use client_net::game::{Command, EntityId, PlayerState};
use client_render::ModelCamera;
use promethee_sim::{DESCEND, JUMP, MAX_PITCH, step_in};

use crate::sim::SimulationSet;

/// Commandes gardées pour rejouer après une correction.
pub const MAX_REPLAY: usize = 128;
/// Écart (m) au-delà duquel on corrige la prédiction.
pub const TOLERANCE: f32 = 0.01;
/// Vitesse de résorption de l'écart affiché (par seconde).
pub const SMOOTHING: f32 = 12.0;
/// Radians par pixel de souris.
pub const MOUSE_SENSITIVITY: f32 = 0.0025;
/// Hauteur des yeux visés par la caméra.
pub const EYE_HEIGHT: f32 = 1.5;

/// Entrées du joueur, mises à jour à chaque image.
#[derive(Resource, Debug, Default)]
pub struct PlayerInput {
    pub forward: i8,
    pub right: i8,
    pub jump: bool,
    /// Descendre en vol (Maj gauche).
    pub descend: bool,
    /// Double appui sur Espace : bascule le vol.
    pub toggle_fly: bool,
    pub yaw: f32,
    pub pitch: f32,
    pub captured: bool,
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
    /// Empreinte de `mesh` ([`promethee_sim::collision::CollisionMesh::checksum`]).
    pub checksum: u64,
    /// Décalage vertical de la carte face à un serveur à sol plat.
    pub flat_offset: f32,
    pub online: bool,
}

/// Joueur local et sa prédiction.
#[derive(Resource, Debug)]
pub struct LocalPlayer {
    /// Entité qui le représente sur le serveur, une fois connue.
    pub id: Option<EntityId>,
    /// État prédit au dernier pas, et celui d'avant (pour l'interpolation).
    pub predicted: PlayerState,
    pub previous: PlayerState,
    /// Commandes envoyées et état prédit juste après chacune.
    pub history: VecDeque<(Command, PlayerState)>,
    pub next_sequence: u32,
    /// Écart d'affichage restant après une correction.
    pub correction: Vec3,
    /// Corrections faites (journal et tests).
    pub corrections: u32,
    /// Géométrie de collision, s'il y en a une.
    pub world: Option<std::sync::Arc<promethee_sim::collision::CollisionMesh>>,
    /// Vol libre (double Espace, hors ligne).
    pub flying: bool,
    /// Face à un serveur : pas de vol (le serveur ne le connaît pas).
    pub online: bool,
}

impl Default for LocalPlayer {
    fn default() -> Self {
        let start = PlayerState::at([0.0, 0.0, 0.0]);
        Self {
            id: None,
            predicted: start,
            previous: start,
            history: VecDeque::new(),
            next_sequence: 1,
            correction: Vec3::ZERO,
            corrections: 0,
            world: None,
            flying: false,
            online: false,
        }
    }
}

impl LocalPlayer {
    /// Un pas de prédiction ; renvoie la commande à envoyer.
    pub fn predict(&mut self, input: &PlayerInput, dt: f32) -> Command {
        let command = Command {
            sequence: self.next_sequence,
            forward: input.forward,
            right: input.right,
            buttons: if input.jump { JUMP } else { 0 } | if input.descend { DESCEND } else { 0 },
            yaw: input.yaw,
            pitch: input.pitch,
        };
        self.next_sequence = self.next_sequence.wrapping_add(1);
        self.previous = self.predicted;
        // Le vol n'existe que hors ligne, dans une carte : le serveur ne le
        // connaît pas.
        if input.toggle_fly && self.world.is_some() && !self.online {
            self.flying = !self.flying;
            info!(
                "vol {}",
                if self.flying {
                    "activé"
                } else {
                    "désactivé"
                }
            );
        }
        self.predicted = match (&self.world, self.flying) {
            (Some(world), true) => {
                let (next, landed) = promethee_sim::step_fly(&self.predicted, &command, dt, world);
                if landed {
                    self.flying = false;
                    info!("vol terminé : posé au sol");
                }
                next
            }
            _ => step_in(&self.predicted, &command, dt, self.world.as_deref()),
        };
        self.history.push_back((command, self.predicted));
        while self.history.len() > MAX_REPLAY {
            self.history.pop_front();
        }
        command
    }

    /// Le serveur a traité jusqu'à `acknowledged` et nous place en `server`.
    /// Renvoie `true` s'il a fallu corriger.
    pub fn reconcile(&mut self, acknowledged: u32, server: &PlayerState, dt: f32) -> bool {
        // Le serveur n'a encore rien traité de nous : il nous place au point
        // d'apparition. On s'y met, sans rejouer.
        if acknowledged == 0 && self.history.is_empty() {
            self.predicted = *server;
            self.previous = *server;
            return false;
        }
        let predicted = self
            .history
            .iter()
            .find(|(command, _)| command.sequence == acknowledged)
            .map(|(_, state)| *state);
        self.history
            .retain(|(command, _)| command.sequence > acknowledged);
        if predicted
            .is_some_and(|p| p.distance(server) <= TOLERANCE && p.grounded == server.grounded)
        {
            return false;
        }
        let before = Vec3::from(self.predicted.position);
        let commands: Vec<Command> = self.history.iter().map(|(command, _)| *command).collect();
        let mut state = *server;
        self.history.clear();
        for command in commands {
            state = step_in(&state, &command, dt, self.world.as_deref());
            self.history.push_back((command, state));
        }
        let shift = before - Vec3::from(state.position);
        self.predicted = state;
        self.previous = state;
        // Grand écart (téléportation, réapparition) : on ne lisse pas.
        self.correction = if shift.length() < 2.0 {
            self.correction + shift
        } else {
            Vec3::ZERO
        };
        self.corrections += 1;
        true
    }
}

pub struct SandboxPlugin;

impl Plugin for SandboxPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PlayerInput>()
            .init_resource::<CommandOutbox>()
            .init_resource::<LocalPlayer>()
            .add_systems(Startup, enter_world)
            .add_systems(
                Update,
                (
                    inspect_map,
                    tune_decals,
                    tune_translucency,
                    cycle_layer_blend,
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

/// F6 (essai) : change le poids des matériaux à deux couches (alpha des
/// sommets, masque du matériau, les deux multipliés) et l'écrit dans le
/// journal.
fn cycle_layer_blend(
    keys: Res<ButtonInput<KeyCode>>,
    mut blend: ResMut<client_render::LayerBlend>,
) {
    if !keys.just_pressed(KeyCode::F6) {
        return;
    }
    blend.0 = (blend.0 + 1) % 3;
    let name = [
        "alpha des sommets",
        "masque du matériau",
        "masque × alpha des sommets",
    ];
    info!(
        "couches superposées : poids = {} (F6)",
        name[usize::from(blend.0)]
    );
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
}

/// Sur une carte avec collision : le joueur apparaît sur son sol et s'y
/// déplace.
fn enter_world(world: Option<Res<MapWorld>>, mut player: ResMut<LocalPlayer>) {
    let Some(world) = world else {
        return;
    };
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
    mut input: ResMut<PlayerInput>,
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
    mut input: ResMut<PlayerInput>,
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
    mut input: ResMut<PlayerInput>,
    mut player: ResMut<LocalPlayer>,
    mut outbox: ResMut<CommandOutbox>,
) {
    let command = player.predict(&input, time.delta_secs());
    input.toggle_fly = false;
    outbox.0.push(command);
}

fn follow_camera(
    time: Res<Time>,
    fixed: Res<Time<Fixed>>,
    scroll: Res<AccumulatedMouseScroll>,
    input: Res<PlayerInput>,
    mut player: ResMut<LocalPlayer>,
    mut camera: ResMut<ModelCamera>,
    mut distance: Local<Option<f32>>,
) {
    let notches = match scroll.unit {
        MouseScrollUnit::Line => scroll.delta.y,
        MouseScrollUnit::Pixel => scroll.delta.y / 40.0,
    };
    let distance = distance.get_or_insert(4.0);
    *distance = (*distance * 0.9f32.powf(notches)).clamp(1.5, 15.0);

    // Résorption de l'écart de correction.
    let decay = (-SMOOTHING * time.delta_secs()).exp();
    player.correction *= decay;

    let position = shown_position(&player, fixed.overstep_fraction());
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

/// Position affichée du joueur local : entre les deux derniers pas, plus
/// l'écart de correction restant.
pub fn shown_position(player: &LocalPlayer, overstep: f32) -> Vec3 {
    Vec3::from(player.previous.position).lerp(
        Vec3::from(player.predicted.position),
        overstep.clamp(0.0, 1.0),
    ) + player.correction
}

#[cfg(test)]
mod tests {
    use super::*;
    use promethee_sim::{replay, step};

    const DT: f32 = 0.016;

    fn walking() -> PlayerInput {
        PlayerInput {
            forward: 127,
            ..PlayerInput::default()
        }
    }

    /// Sol plat de 40 × 40 m à y = 0.
    fn floor() -> std::sync::Arc<promethee_sim::collision::CollisionMesh> {
        std::sync::Arc::new(promethee_sim::collision::CollisionMesh::new(
            vec![
                [-20.0, 0.0, -20.0],
                [20.0, 0.0, -20.0],
                [20.0, 0.0, 20.0],
                [-20.0, 0.0, 20.0],
            ],
            vec![[0, 3, 2], [0, 2, 1]],
        ))
    }

    #[test]
    fn double_space_flies_offline_only() {
        let up = PlayerInput {
            jump: true,
            ..PlayerInput::default()
        };
        let toggle = PlayerInput {
            toggle_fly: true,
            ..up
        };
        // Hors ligne, dans une carte : le vol s'active et fait monter.
        let mut player = LocalPlayer {
            world: Some(floor()),
            ..LocalPlayer::default()
        };
        player.predict(&toggle, DT);
        assert!(player.flying);
        for _ in 0..120 {
            player.predict(&up, DT);
        }
        assert!(
            player.flying && player.predicted.position[1] > 10.0,
            "{:?}",
            player.predicted
        );
        // En ligne : jamais de vol (le serveur ne le connaît pas).
        let mut online = LocalPlayer {
            world: Some(floor()),
            online: true,
            ..LocalPlayer::default()
        };
        online.predict(&toggle, DT);
        assert!(!online.flying);
    }

    #[test]
    fn agreeing_server_needs_no_correction() {
        let mut player = LocalPlayer::default();
        let mut server = player.predicted;
        let input = walking();
        let commands: Vec<Command> = (0..10).map(|_| player.predict(&input, DT)).collect();
        // Le serveur a traité les 6 premières, avec la même simulation.
        for command in &commands[..6] {
            server = step(&server, command, DT);
        }
        let before = player.predicted;
        assert!(!player.reconcile(commands[5].sequence, &server, DT));
        assert_eq!(player.predicted, before);
        assert_eq!(
            player.history.len(),
            4,
            "seules les commandes non acquittées restent"
        );
    }

    #[test]
    fn disagreement_rewinds_and_replays() {
        let mut player = LocalPlayer::default();
        let input = walking();
        let commands: Vec<Command> = (0..10).map(|_| player.predict(&input, DT)).collect();
        // Le serveur nous a bloqués à 1 m (un mur, par exemple) après la 6e commande.
        let mut server = player.history[5].1;
        server.position[2] = 1.0;
        assert!(player.reconcile(commands[5].sequence, &server, DT));
        let expected = replay(&server, &commands[6..], DT);
        assert_eq!(player.predicted, expected);
        assert_eq!(player.corrections, 1);
        // L'affichage part de l'ancienne position et rejoint la nouvelle.
        assert!(player.correction.length() > 0.0);
        assert!((shown_position(&player, 1.0) - Vec3::from(expected.position)).length() > 0.0);
    }

    #[test]
    fn first_server_state_places_the_player() {
        let mut player = LocalPlayer::default();
        let spawn = PlayerState::at([2.0, 0.0, -5.0]);
        assert!(!player.reconcile(0, &spawn, DT));
        assert_eq!(player.predicted, spawn);
    }
}
