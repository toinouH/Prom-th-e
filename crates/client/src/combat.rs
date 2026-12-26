// SPDX-License-Identifier: MIT
//! Le tir vu par le joueur : balles, impacts, arme en main, réticule, munitions
//! et vie des cibles.
//!
//! Le joueur voit partir ses balles tout de suite ([`Combat::fired`], d'après
//! ce qu'il a à l'écran) ; les touches ne s'affichent qu'une fois jugées
//! ([`Combat::judged`]), par le serveur ou, hors ligne, par [`Offline`], qui
//! fait vivre les robots ici avec le même code.

use std::sync::Arc;

use bevy::prelude::*;
use bevy::text::FontSize;
use client_assets::model::{MeshPart, ModelMesh, Vertex};
use client_game::GameWorld;
use client_net::game::{Appearance, EntityState, GameEvent, Shot, WeaponState};
use client_render::{ModelCamera, ModelInstance, PartMaterial};
use promethee_sim::PlayerState;
use promethee_sim::arena::{Arena, BOT_HEALTH, BOT_HERO};
use promethee_sim::collision::CollisionMesh;
use promethee_sim::combat::{TRAINING_RIFLE, aim, trace};

use crate::menu::Fonts;
use crate::sim::{Game, HeroModel};

/// Durée d'affichage d'une balle, d'un éclat et d'une marque, en secondes.
const TRACER: f64 = 0.06;
const SPARK: f64 = 0.07;
const MARK: f64 = 12.0;
/// Marques gardées au plus.
const MAX_MARKS: usize = 48;
/// Durée de la confirmation d'une touche, en secondes.
const CONFIRM: f64 = 0.18;
/// Chute d'une cible, puis disparition, en secondes.
const FALL: f64 = 0.35;
const GONE: f64 = 1.2;
/// Tireur local hors ligne (les entités ont des identifiants plus petits).
const OFFLINE_SHOOTER: u32 = u32::MAX;
/// Bout du canon dans le repère de la vue (droite, haut, avant), en mètres.
const MUZZLE: Vec3 = Vec3::new(0.15, -0.14, 0.72);

/// Robots simulés chez le joueur quand il n'y a pas de serveur.
#[derive(Resource)]
pub struct Offline {
    /// Robots demandés, placés à l'entrée dans la carte.
    pub bots: usize,
    arena: Arena,
    tick: u32,
    announced: Vec<u16>,
}

impl Offline {
    pub fn new(bots: usize) -> Self {
        Self {
            bots,
            arena: Arena::default(),
            tick: 0,
            announced: Vec::new(),
        }
    }

    /// Place les robots autour du joueur ; renvoie son arme.
    pub fn enter(&mut self, world: Option<&CollisionMesh>, spawn: [f32; 3]) -> WeaponState {
        self.arena = Arena::new(self.bots, world, spawn);
        info!("robots d'entraînement : {}", self.arena.bots.len());
        WeaponState::full(&TRAINING_RIFLE)
    }

    /// Un pas : tir éventuel du joueur, puis robots. Les nouvelles prennent
    /// le même chemin que celles d'un serveur.
    pub fn step(
        &mut self,
        shot: Option<(&PlayerState, u32)>,
        dt: f32,
        world: Option<&CollisionMesh>,
        events: &mut Vec<GameEvent>,
    ) {
        if let Some((state, seen)) = shot {
            let shot = self
                .arena
                .fire(OFFLINE_SHOOTER, state, &TRAINING_RIFLE, seen, world);
            events.push(GameEvent::Shot(shot));
        }
        self.tick += 1;
        self.arena.step(self.tick, dt, world);
        let first = self.announced.is_empty();
        self.announced.resize(self.arena.bots.len(), 0);
        for (bot, announced) in self.arena.bots.iter().zip(&mut self.announced) {
            if first {
                events.push(GameEvent::EntitySpawned {
                    id: bot.id,
                    appearance: Appearance {
                        hero: BOT_HERO.into(),
                        skin: None,
                    },
                });
            }
            events.push(GameEvent::EntityMoved {
                id: bot.id,
                tick: self.tick,
                state: EntityState {
                    position: bot.state.position,
                    yaw: bot.state.yaw,
                },
            });
            if first || *announced != bot.health {
                *announced = bot.health;
                events.push(GameEvent::EntityHealth {
                    id: bot.id,
                    health: bot.health,
                    max: BOT_HEALTH,
                });
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Trail {
    from: Vec3,
    to: Vec3,
    at: f64,
}

#[derive(Clone, Copy, Debug)]
struct Mark {
    point: Vec3,
    normal: Vec3,
    at: f64,
}

/// Dernière touche confirmée.
#[derive(Clone, Copy, Debug)]
struct Confirmed {
    at: f64,
    head: bool,
    killed: bool,
}

/// Effets du tir en cours d'affichage.
#[derive(Resource, Default)]
pub struct Combat {
    trails: Vec<Trail>,
    marks: Vec<Mark>,
    confirmed: Option<Confirmed>,
    /// Dernier départ de balle du joueur (recul de l'arme).
    fired_at: Option<f64>,
    pub downed: u32,
    models: Option<Models>,
}

impl Combat {
    /// Une balle du joueur part de `state` : effets immédiats, d'après ce
    /// que montre l'écran.
    pub fn fired(&mut self, state: &PlayerState, game: &GameWorld, now: f64) {
        let (origin, direction) = aim(state);
        let targets: Vec<_> = game
            .remotes_at(now)
            .filter(|(remote, _)| remote.health.is_some_and(|(health, _)| health > 0))
            .map(|(remote, shown)| (remote.id, shown.position))
            .collect();
        let impact = trace(
            origin,
            direction,
            TRAINING_RIFLE.range,
            game.local.world.as_deref(),
            targets,
        );
        let (eye, look) = (Vec3::from(origin), Vec3::from(direction));
        self.fired_at = Some(now);
        self.add(muzzle(eye, look), impact.point.into(), now);
        if impact.target.is_none() {
            self.mark(impact.point.into(), impact.normal.into(), now);
        }
    }

    /// Un tir jugé : confirmation pour le joueur, effets pour les autres.
    pub fn judged(&mut self, shot: &Shot, local: Option<u32>, now: f64) {
        if shot.shooter == OFFLINE_SHOOTER || Some(shot.shooter) == local {
            if let Some(hit) = shot.hit {
                self.downed += u32::from(hit.killed);
                self.confirmed = Some(Confirmed {
                    at: now,
                    head: hit.head,
                    killed: hit.killed,
                });
            }
            return;
        }
        let (from, to) = (Vec3::from(shot.from), Vec3::from(shot.to));
        self.add(from - Vec3::Y * 0.2, to, now);
        if shot.hit.is_none() {
            self.mark(to, shot.normal.into(), now);
        }
    }

    fn add(&mut self, from: Vec3, to: Vec3, now: f64) {
        self.trails.push(Trail { from, to, at: now });
    }

    fn mark(&mut self, point: Vec3, normal: Vec3, now: f64) {
        if normal == Vec3::ZERO {
            return; // rien touché
        }
        if self.marks.len() >= MAX_MARKS {
            self.marks.remove(0);
        }
        self.marks.push(Mark {
            point,
            normal,
            at: now,
        });
    }

    /// Effets et, en vue à la première personne, arme en main.
    pub fn instances(
        &mut self,
        camera: &ModelCamera,
        weapon: Option<&WeaponState>,
        first_person: bool,
        now: f64,
        out: &mut Vec<ModelInstance>,
    ) {
        self.trails.retain(|t| now - t.at < TRACER);
        self.marks.retain(|m| now - m.at < MARK);
        let models = self.models.get_or_insert_with(Models::new);
        for mark in &self.marks {
            let turn = Quat::from_rotation_arc(Vec3::Y, mark.normal);
            let lifted = mark.point + mark.normal * 0.004;
            out.push(
                models
                    .mark
                    .at(Mat4::from_rotation_translation(turn, lifted)),
            );
            if now - mark.at < SPARK {
                let size = Vec3::splat(0.05);
                out.push(models.light.at(Mat4::from_scale_rotation_translation(
                    size,
                    turn,
                    mark.point + mark.normal * 0.03,
                )));
            }
        }
        for trail in &self.trails {
            let path = trail.to - trail.from;
            let Some(direction) = path.try_normalize() else {
                continue;
            };
            // Un trait qui file vers l'impact.
            let part = ((now - trail.at) / TRACER) as f32;
            let length = (path.length() * 0.5).min(12.0);
            // Tout le trait reste entre le canon et l'impact.
            let run = (path.length() - length) * part.clamp(0.0, 1.0);
            let middle = trail.from + direction * (length * 0.5 + run);
            out.push(models.light.at(Mat4::from_scale_rotation_translation(
                Vec3::new(0.012, 0.012, length),
                Quat::from_rotation_arc(Vec3::Z, direction),
                middle,
            )));
        }
        let Some(weapon) = weapon.filter(|_| first_person) else {
            return;
        };
        let look = (camera.target - camera.eye).normalize_or(Vec3::Z);
        let kick = self
            .fired_at
            .map_or(0.0, |at| (1.0 - (now - at) as f32 / 0.1).clamp(0.0, 1.0));
        // Rechargement : l'arme s'abaisse puis revient.
        let half = TRAINING_RIFLE.reload * 0.5;
        let lowered = if weapon.reload > 0.0 {
            ((half - (weapon.reload - half).abs()) / 0.25).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let view = view_rotation(look);
        let offset = Vec3::new(0.15, -0.15 - lowered * 0.25, 0.44 - kick * 0.03);
        let tilt = Quat::from_rotation_x(lowered * 0.6 - kick * 0.03);
        out.push(models.rifle.at(Mat4::from_scale_rotation_translation(
            Vec3::splat(0.7),
            view * tilt,
            camera.eye + view * mirrored(offset),
        )));
    }
}

/// (droite, haut, avant) → repère de la vue, où +X est à gauche : comme les
/// héros, l'avant est +Z.
fn mirrored(v: Vec3) -> Vec3 {
    Vec3::new(-v.x, v.y, v.z)
}

fn view_rotation(look: Vec3) -> Quat {
    let yaw = look.x.atan2(look.z);
    let pitch = look.y.clamp(-1.0, 1.0).asin();
    Quat::from_rotation_y(yaw) * Quat::from_rotation_x(-pitch)
}

fn muzzle(eye: Vec3, look: Vec3) -> Vec3 {
    eye + view_rotation(look) * mirrored(MUZZLE)
}

/// Place d'une cible à terre depuis `down` secondes : elle bascule en
/// arrière, puis disparaît (`None`).
pub fn fallen(transform: Mat4, down: f64) -> Option<Mat4> {
    if down > GONE {
        return None;
    }
    let part = (down / FALL).clamp(0.0, 1.0) as f32;
    Some(transform * Mat4::from_rotation_x(-std::f32::consts::FRAC_PI_2 * part * part))
}

/// Modèle d'effet : maillage et matériau, partagés entre ses instances.
struct Model {
    mesh: Arc<ModelMesh>,
    materials: Arc<[PartMaterial]>,
}

impl Model {
    fn at(&self, transform: Mat4) -> ModelInstance {
        ModelInstance {
            mesh: self.mesh.clone(),
            transform,
            materials: Some(self.materials.clone()),
        }
    }
}

/// Formes simples, faites ici : aucun asset.
struct Models {
    mark: Model,
    light: Model,
    rifle: Model,
}

impl Models {
    fn new() -> Self {
        let model = |mesh, overlay, additive| Model {
            mesh: Arc::new(mesh),
            materials: Arc::from([PartMaterial {
                color: [1.0; 3],
                base_color: None,
                hidden: false,
                cutout: false,
                second_color: None,
                overlay,
                translucent: None,
                additive,
                occlusion: None,
                occlusion_uv1: false,
                normals: None,
                surface: None,
            }]),
        };
        let mut light = Shape::default();
        light.block(Vec3::splat(-0.5), Vec3::splat(0.5), [1.0, 0.72, 0.35]);
        let (dark, grey, orange) = ([0.03, 0.035, 0.045], [0.16, 0.17, 0.19], [0.8, 0.3, 0.05]);
        let mut rifle = Shape::default();
        // Corps, canon, chargeur, crosse, poignée, viseur.
        for (low, high, color) in [
            ([-0.025, -0.03, -0.1], [0.025, 0.04, 0.22], grey),
            ([-0.012, 0.0, 0.22], [0.012, 0.024, 0.4], dark),
            ([-0.016, -0.12, 0.06], [0.016, -0.03, 0.12], orange),
            ([-0.018, -0.05, -0.26], [0.018, 0.02, -0.1], dark),
            ([-0.015, -0.11, -0.07], [0.015, -0.03, -0.03], dark),
            ([-0.006, 0.04, 0.0], [0.006, 0.06, 0.06], dark),
        ] {
            rifle.block(low.into(), high.into(), color);
        }
        Self {
            mark: model(disc(0.045, [0.015; 3]), true, false),
            light: model(light.finish(), false, true),
            rifle: model(rifle.finish(), false, false),
        }
    }
}

/// Robot de secours, quand aucun modèle de héros n'est installé : des pavés à
/// la taille de la zone de touche.
pub fn robot() -> HeroModel {
    let (body, joint, head) = ([0.55, 0.57, 0.6], [0.1, 0.11, 0.13], [0.85, 0.35, 0.08]);
    let mut shape = Shape::default();
    for (low, high, color) in [
        ([-0.26, 0.75, -0.16], [0.26, 1.38, 0.16], body),
        ([-0.2, 0.62, -0.12], [0.2, 0.75, 0.12], joint),
        ([-0.22, 0.0, -0.1], [-0.05, 0.62, 0.1], body),
        ([0.05, 0.0, -0.1], [0.22, 0.62, 0.1], body),
        ([-0.36, 0.7, -0.08], [-0.28, 1.34, 0.08], joint),
        ([0.28, 0.7, -0.08], [0.36, 1.34, 0.08], joint),
        ([-0.05, 1.38, -0.05], [0.05, 1.46, 0.05], joint),
        ([-0.14, 1.46, -0.14], [0.14, 1.78, 0.14], head),
        ([-0.1, 1.6, 0.14], [0.1, 1.67, 0.16], joint),
    ] {
        shape.block(low.into(), high.into(), color);
    }
    HeroModel {
        mesh: Arc::new(shape.finish()),
        materials: None,
    }
}

fn vertex(position: Vec3, normal: Vec3, color: [f32; 3], weight: f32) -> Vertex {
    Vertex {
        position: position.into(),
        normal: normal.into(),
        color,
        uv: [0.0; 2],
        weight,
        uv1: [0.0; 2],
        tangent: [0; 4],
    }
}

#[derive(Default)]
struct Shape(ModelMesh);

impl Shape {
    /// Pavé aux faces planes.
    fn block(&mut self, low: Vec3, high: Vec3, color: [f32; 3]) {
        let (center, half) = ((low + high) * 0.5, (high - low) * 0.5);
        for axis in 0..3 {
            for side in [-1.0, 1.0] {
                let normal =
                    Vec3::from_array(std::array::from_fn(|k| if k == axis { side } else { 0.0 }));
                // Deux côtés de la face, dans l'ordre qui la tourne dehors.
                let u = Vec3::from_array(std::array::from_fn(|k| {
                    f32::from(u8::from(k == (axis + 1) % 3))
                }));
                let v = normal.cross(u);
                let first = self.0.vertices.len() as u32;
                for (a, b) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                    let corner = center + (normal + u * a + v * b) * half;
                    self.0.vertices.push(vertex(corner, normal, color, 1.0));
                }
                self.0
                    .indices
                    .extend([0, 1, 2, 0, 2, 3].map(|index| first + index));
            }
        }
    }

    fn finish(self) -> ModelMesh {
        finish(self.0)
    }
}

/// Disque à plat (face vers +Y), opaque au centre et fondu au bord.
fn disc(radius: f32, color: [f32; 3]) -> ModelMesh {
    const SIDES: u32 = 10;
    let mut mesh = ModelMesh::default();
    mesh.vertices.push(vertex(Vec3::ZERO, Vec3::Y, color, 1.0));
    for (ring, weight) in [(0.45, 0.9), (1.0, 0.0)] {
        for side in 0..SIDES {
            let (sin, cos) = (side as f32 / SIDES as f32 * std::f32::consts::TAU).sin_cos();
            let place = Vec3::new(sin, 0.0, cos) * radius * ring;
            mesh.vertices.push(vertex(place, Vec3::Y, color, weight));
        }
    }
    for side in 0..SIDES {
        let (a, b) = (1 + side, 1 + (side + 1) % SIDES);
        let (c, d) = (a + SIDES, b + SIDES);
        mesh.indices.extend([0, a, b, a, c, d, a, d, b]);
    }
    finish(mesh)
}

fn finish(mut mesh: ModelMesh) -> ModelMesh {
    let points = || mesh.vertices.iter().map(|v| Vec3::from(v.position));
    let low = points().fold(Vec3::INFINITY, Vec3::min);
    let high = points().fold(Vec3::NEG_INFINITY, Vec3::max);
    mesh.bounds = [low.into(), high.into()];
    mesh.parts = vec![MeshPart {
        first_index: 0,
        index_count: mesh.indices.len() as u32,
    }];
    mesh
}

/// Interface de jeu : réticule, munitions, touches et vie des cibles.
pub struct HudPlugin;

impl Plugin for HudPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, spawn_hud)
            .add_systems(Update, (show_ammo, show_confirmation, show_bars));
    }
}

/// Barres de vie affichées au plus.
const BARS: usize = 8;
/// Largeur d'une barre de vie, en pixels de l'interface.
const BAR_WIDTH: f32 = 70.0;
const WHITE: Color = Color::srgba(1.0, 1.0, 1.0, 0.9);
const HEAD_COLOR: Color = Color::srgb(1.0, 0.78, 0.2);
const KILL_COLOR: Color = Color::srgb(1.0, 0.25, 0.2);

/// Racine, montrée seulement avec une arme.
#[derive(Component)]
struct Hud;

#[derive(Component)]
struct AmmoText;

#[derive(Component)]
struct StatusText;

/// Trait de la confirmation de touche.
#[derive(Component)]
struct ConfirmMark;

#[derive(Component)]
struct Bar(usize);

#[derive(Component)]
struct BarFill(usize);

fn spawn_hud(mut commands: Commands, fonts: Res<Fonts>) {
    let text = |size: f32, bold: bool| {
        let font = if bold { &fonts.bold } else { &fonts.regular };
        (
            Text::new(""),
            TextFont {
                font: font.into(),
                font_size: FontSize::Px(size),
                ..default()
            },
            TextColor(WHITE),
        )
    };
    // Trait centré sur le réticule, décalé et tourné.
    let stroke = |x: f32, y: f32, width: f32, height: f32, turn: f32| {
        (
            Node {
                position_type: PositionType::Absolute,
                left: percent(50),
                top: percent(50),
                width: px(width),
                height: px(height),
                margin: UiRect {
                    left: px(x - width * 0.5),
                    top: px(y - height * 0.5),
                    ..default()
                },
                ..default()
            },
            UiTransform::from_rotation(Rot2::radians(turn)),
        )
    };
    commands
        .spawn((
            Hud,
            Visibility::Hidden,
            Pickable::IGNORE,
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                ..default()
            },
        ))
        .with_children(|hud| {
            for (x, y, width, height) in [
                (0.0, 0.0, 3.0, 3.0),
                (-11.0, 0.0, 8.0, 2.0),
                (11.0, 0.0, 8.0, 2.0),
                (0.0, -11.0, 2.0, 8.0),
                (0.0, 11.0, 2.0, 8.0),
            ] {
                hud.spawn((stroke(x, y, width, height, 0.0), BackgroundColor(WHITE)));
            }
            for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                hud.spawn((
                    ConfirmMark,
                    Visibility::Hidden,
                    stroke(
                        x * 13.0,
                        y * 13.0,
                        13.0,
                        3.0,
                        x * y * std::f32::consts::FRAC_PI_4,
                    ),
                    BackgroundColor(WHITE),
                ));
            }
            hud.spawn(Node {
                position_type: PositionType::Absolute,
                right: px(56),
                bottom: px(44),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::End,
                ..default()
            })
            .with_children(|corner| {
                corner.spawn((StatusText, text(20.0, false)));
                corner.spawn((AmmoText, text(52.0, true)));
            });
            for index in 0..BARS {
                hud.spawn((
                    Bar(index),
                    Visibility::Hidden,
                    Node {
                        position_type: PositionType::Absolute,
                        width: px(BAR_WIDTH),
                        height: px(7),
                        padding: UiRect::all(px(1)),
                        ..default()
                    },
                    BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.6)),
                    children![(
                        BarFill(index),
                        Node {
                            width: percent(100),
                            height: percent(100),
                            ..default()
                        },
                        BackgroundColor(KILL_COLOR),
                    )],
                ));
            }
        });
}

fn show_ammo(
    game: Res<Game>,
    combat: Res<Combat>,
    mut hud: Query<&mut Visibility, With<Hud>>,
    mut ammo: Query<(&mut Text, &mut TextColor), With<AmmoText>>,
    mut status: Query<&mut Text, (With<StatusText>, Without<AmmoText>)>,
) {
    let weapon = game.local.weapon;
    for mut visibility in &mut hud {
        visibility.set_if_neq(if weapon.is_some() {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }
    let Some(weapon) = weapon else {
        return;
    };
    for (mut text, mut color) in &mut ammo {
        let shown = format!("{} / {}", weapon.ammo, TRAINING_RIFLE.magazine);
        text.set_if_neq(Text(shown));
        let low = weapon.ammo <= TRAINING_RIFLE.magazine / 5;
        color.set_if_neq(TextColor(if low { KILL_COLOR } else { WHITE }));
    }
    for mut text in &mut status {
        let shown = if weapon.reload > 0.0 {
            "Rechargement…".to_owned()
        } else if combat.downed > 0 {
            format!("Robots abattus : {}", combat.downed)
        } else {
            TRAINING_RIFLE.name.to_owned()
        };
        text.set_if_neq(Text(shown));
    }
}

fn show_confirmation(
    combat: Res<Combat>,
    time: Res<Time<Real>>,
    mut marks: Query<(&mut Visibility, &mut BackgroundColor), With<ConfirmMark>>,
) {
    let now = time.elapsed_secs_f64();
    let shown = combat.confirmed.filter(|c| {
        // Une cible abattue se voit plus longtemps.
        now - c.at < if c.killed { CONFIRM * 2.5 } else { CONFIRM }
    });
    for (mut visibility, mut color) in &mut marks {
        visibility.set_if_neq(if shown.is_some() {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
        if let Some(hit) = shown {
            color.set_if_neq(BackgroundColor(match (hit.killed, hit.head) {
                (true, _) => KILL_COLOR,
                (_, true) => HEAD_COLOR,
                _ => WHITE,
            }));
        }
    }
}

/// Vie des cibles blessées, au-dessus de leur tête, si rien ne les cache.
fn show_bars(
    game: Res<Game>,
    camera: Res<ModelCamera>,
    time: Res<Time<Real>>,
    scale: Res<UiScale>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
    mut bars: Query<(&Bar, &mut Node, &mut Visibility), Without<BarFill>>,
    mut fills: Query<(&BarFill, &mut Node), Without<Bar>>,
) {
    let Ok(window) = windows.single() else {
        return;
    };
    let size = window.size() / scale.0;
    let projection = camera.view_projection(window.width() / window.height().max(1.0));
    let wounded: Vec<(Vec2, f32)> = game
        .remotes_at(time.elapsed_secs_f64())
        .filter_map(|(remote, shown)| {
            let (health, max) = remote.health.filter(|(h, max)| *h > 0 && h < max)?;
            let top = Vec3::from(shown.position) + Vec3::Y * 2.05;
            let place = projection * top.extend(1.0);
            if place.w <= 0.1 {
                return None;
            }
            let toward = top - camera.eye;
            let hidden = game.local.world.as_ref().is_some_and(|world| {
                world.blocked(camera.eye.into(), toward.into(), toward.length())
            });
            let at = Vec2::new(place.x, -place.y) / place.w * 0.5 + 0.5;
            (!hidden).then_some((at * size, f32::from(health) / f32::from(max)))
        })
        .take(BARS)
        .collect();
    for (Bar(index), mut node, mut visibility) in &mut bars {
        let Some((at, _)) = wounded.get(*index) else {
            visibility.set_if_neq(Visibility::Hidden);
            continue;
        };
        visibility.set_if_neq(Visibility::Inherited);
        (node.left, node.top) = (px(at.x - BAR_WIDTH * 0.5), px(at.y));
    }
    for (BarFill(index), mut node) in &mut fills {
        if let Some((_, part)) = wounded.get(*index) {
            node.width = percent(part * 100.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hors ligne : le joueur tire sur ce qu'il voit, la touche est jugée,
    /// comptée, et la cible tombe.
    #[test]
    fn offline_shots_down_a_bot() {
        let mut offline = Offline::new(3);
        let mut game = GameWorld::default();
        let mut combat = Combat::default();
        game.local.weapon = Some(offline.enter(None, [0.0; 3]));
        let dt = 0.016;
        let mut events = Vec::new();
        for step in 0..150 {
            let now = f64::from(step) * f64::from(dt);
            for event in events.drain(..) {
                if let Some(client_game::Change::Shot(shot)) = game.apply(event, now) {
                    combat.judged(&shot, None, now);
                }
            }
            // Le premier robot est droit devant : viser le corps.
            let input = client_game::PlayerInput {
                fire: step > 10,
                pitch: (-0.7f32 / 7.0).atan(),
                seen: game.seen_at(now),
                ..default()
            };
            let done = game.local.predict(&input, dt);
            let state = game.local.predicted;
            if done.fired {
                combat.fired(&state, &game, now);
            }
            let shot = done.fired.then_some((&state, done.command.seen));
            offline.step(shot, dt, None, &mut events);
            if combat.downed > 0 {
                break;
            }
        }
        assert_eq!(combat.downed, 1);
        assert!(combat.confirmed.unwrap().killed);
        assert!(combat.marks.is_empty(), "toutes les balles ont touché");
        assert_eq!(game.local.weapon.unwrap().ammo, 20);
        let fell: Vec<_> = game.remotes.values().filter(|r| r.fell.is_some()).collect();
        assert_eq!(fell.len(), 1);
    }

    #[test]
    fn shapes_face_outwards() {
        let mut shape = Shape::default();
        shape.block(Vec3::splat(-1.0), Vec3::splat(1.0), [1.0; 3]);
        for mesh in [shape.finish(), disc(1.0, [0.0; 3])] {
            for face in mesh.indices.as_chunks::<3>().0 {
                let [a, b, c] = face.map(|i| mesh.vertices[i as usize]);
                let point = |v: &Vertex| Vec3::from(v.position);
                let side = (point(&b) - point(&a)).cross(point(&c) - point(&a));
                assert!(side.dot(a.normal.into()) > 0.0);
            }
        }
    }

    /// L'arme est à droite et sous le regard, canon vers l'avant.
    #[test]
    fn the_muzzle_is_on_the_right() {
        // Regard vers +Z : la droite est -X.
        let ahead = muzzle(Vec3::ZERO, Vec3::Z);
        assert!(ahead.x < 0.0 && ahead.y < 0.0 && ahead.z > 0.5, "{ahead}");
        let up = muzzle(Vec3::ZERO, Vec3::new(0.0, 0.7, 0.7).normalize());
        assert!(up.y > 0.2, "{up}");
    }
}
