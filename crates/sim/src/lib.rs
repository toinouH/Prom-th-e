// SPDX-License-Identifier: MIT
//! Simulation partagée : le même code tourne sur le serveur (autoritaire) et
//! sur le client (prédiction du joueur local). Pour que la prédiction tombe
//! juste, [`step`] doit donner le même résultat des deux côtés : pas de
//! hasard, pas d'horloge, que des `f32` et des opérations élémentaires.
//!
//! Repère : Y vers le haut, mètres, secondes. Un lacet de 0 regarde vers +Z ;
//! le vecteur « avant » est `(sin lacet, 0, cos lacet)` et la droite
//! `(-cos lacet, 0, sin lacet)`.
//!
//! Sans carte ([`step`]), le sol est un plan à `y = 0`. Avec la géométrie
//! de collision d'une carte ([`step_in`]), le joueur est une capsule
//! verticale : il se pose sur les sols, monte les marches, glisse le long
//! des murs et se cogne aux plafonds.

pub mod arena;
pub mod collision;
pub mod combat;
pub mod heroes;

/// Vitesse de déplacement au sol, en m/s (celle de la plupart des héros).
pub const MOVE_SPEED: f32 = 5.5;
/// Vitesse verticale au moment du saut, en m/s.
pub const JUMP_SPEED: f32 = 5.0;
/// Gravité, en m/s².
pub const GRAVITY: f32 = 12.0;
/// Hauteur du sol.
pub const GROUND: f32 = 0.0;
/// Limite du tangage (regarder en haut ou en bas), en radians.
pub const MAX_PITCH: f32 = 1.5;

/// Rayon de la capsule du joueur, en mètres.
pub const RADIUS: f32 = 0.35;
/// Hauteur de la capsule (pieds → sommet du crâne).
pub const HEIGHT: f32 = 1.8;
/// Hauteur de marche franchie sans sauter.
pub const STEP_HEIGHT: f32 = 0.45;
/// Une surface dont la normale a une composante verticale au moins égale
/// est un sol (pente de 45° au plus).
pub const WALKABLE: f32 = 0.7;
/// Vitesse verticale maximale d'une glissade (m/s).
pub const MAX_SLIDE: f32 = 20.0;
/// Marge sous la hauteur des pieds où une surface « No Walk » est encore
/// considérée sous eux (arrondis de la glissade).
const SLIDE_TOLERANCE: f32 = 0.05;
/// Distance sous les pieds à laquelle un joueur au sol reste collé au sol
/// (descente de marches et de pentes sans décoller).
pub const SNAP: f32 = 0.3;

/// Bouton : saut (en vol : monter).
pub const JUMP: u8 = 1;
/// Bouton : descendre (en vol).
pub const DESCEND: u8 = 2;
/// Bouton : courir (héros qui savent le faire, voir [`heroes`]).
pub const SPRINT: u8 = 16;
/// Vitesse horizontale en vol, en m/s.
pub const FLY_SPEED: f32 = 11.0;
/// Vitesse verticale en vol, en m/s.
pub const FLY_CLIMB: f32 = 8.0;

/// Entrées du joueur pour un pas de simulation.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Command {
    /// Numéro croissant, attribué par le client ; sert d'accusé de réception.
    pub sequence: u32,
    /// Avant (+) / arrière (−), de −127 à 127.
    pub forward: i8,
    /// Droite (+) / gauche (−), de −127 à 127.
    pub right: i8,
    /// Boutons ([`JUMP`]…).
    pub buttons: u8,
    /// Orientation de la vue au moment de la commande, en radians.
    pub yaw: f32,
    pub pitch: f32,
    /// Instant du serveur affiché au joueur, en ticks × 256
    /// ([`arena::SEEN_UNIT`]) : un tir est jugé selon ce qu'il voyait. 0 :
    /// inconnu.
    pub seen: u32,
}

impl Command {
    /// Taille d'une commande dans le format binaire.
    pub const SIZE: usize = 19;

    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut bytes = [0; Self::SIZE];
        bytes[0..4].copy_from_slice(&self.sequence.to_le_bytes());
        bytes[4] = self.forward as u8;
        bytes[5] = self.right as u8;
        bytes[6] = self.buttons;
        bytes[7..11].copy_from_slice(&self.yaw.to_le_bytes());
        bytes[11..15].copy_from_slice(&self.pitch.to_le_bytes());
        bytes[15..19].copy_from_slice(&self.seen.to_le_bytes());
        bytes
    }

    /// Lit une commande ; `None` si les angles ne sont pas des nombres finis.
    pub fn from_bytes(bytes: &[u8; Self::SIZE]) -> Option<Self> {
        let f32_at = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().expect("4"));
        let command = Self {
            sequence: u32::from_le_bytes(bytes[0..4].try_into().expect("4")),
            forward: bytes[4] as i8,
            right: bytes[5] as i8,
            buttons: bytes[6],
            yaw: f32_at(7),
            pitch: f32_at(11),
            seen: u32::from_le_bytes(bytes[15..19].try_into().expect("4")),
        };
        (command.yaw.is_finite() && command.pitch.is_finite()).then_some(command)
    }
}

/// État d'un joueur.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlayerState {
    pub position: [f32; 3],
    pub velocity: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub grounded: bool,
}

impl PlayerState {
    /// Un joueur posé au sol en `position`.
    pub fn at(position: [f32; 3]) -> Self {
        Self {
            position,
            grounded: position[1] <= GROUND,
            ..Self::default()
        }
    }

    /// Écart de position avec un autre état, en mètres.
    pub fn distance(&self, other: &Self) -> f32 {
        let [x, y, z] = self.position;
        let [a, b, c] = other.position;
        ((x - a) * (x - a) + (y - b) * (y - b) + (z - c) * (z - c)).sqrt()
    }
}

fn axis(value: i8) -> f32 {
    (f32::from(value) / 127.0).clamp(-1.0, 1.0)
}

/// Avance la simulation d'un pas de `dt` secondes avec `command`.
pub fn step(state: &PlayerState, command: &Command, dt: f32) -> PlayerState {
    step_flat(state, command, dt, MOVE_SPEED)
}

fn step_flat(state: &PlayerState, command: &Command, dt: f32, speed: f32) -> PlayerState {
    let mut next = *state;
    next.yaw = command.yaw;
    next.pitch = command.pitch.clamp(-MAX_PITCH, MAX_PITCH);

    // Déplacement horizontal : direction normalisée, vitesse constante au sol
    // comme en l'air (pas encore d'inertie ni de contrôle aérien réduit).
    let (sin, cos) = command.yaw.sin_cos();
    let (forward, right) = (axis(command.forward), axis(command.right));
    let mut x = sin * forward - cos * right;
    let mut z = cos * forward + sin * right;
    let length = (x * x + z * z).sqrt();
    if length > 1.0 {
        x /= length;
        z /= length;
    }
    next.velocity[0] = x * speed;
    next.velocity[2] = z * speed;

    // Vertical : saut depuis le sol, puis gravité.
    if state.grounded && command.buttons & JUMP != 0 {
        next.velocity[1] = JUMP_SPEED;
        next.grounded = false;
    } else if !state.grounded {
        next.velocity[1] -= GRAVITY * dt;
    }
    for axis in 0..3 {
        next.position[axis] += next.velocity[axis] * dt;
    }
    if next.position[1] <= GROUND {
        next.position[1] = GROUND;
        next.velocity[1] = 0.0;
        next.grounded = true;
    }
    next
}

/// Comme [`step`], dans la géométrie de collision `world` (sans géométrie :
/// [`step`], sol plat).
pub fn step_in(
    state: &PlayerState,
    command: &Command,
    dt: f32,
    world: Option<&collision::CollisionMesh>,
) -> PlayerState {
    step_at(state, command, dt, world, MOVE_SPEED)
}

/// Comme [`step_in`], à la vitesse `speed` (m/s) : celle de
/// [`heroes::Kit::speed`].
pub fn step_at(
    state: &PlayerState,
    command: &Command,
    dt: f32,
    world: Option<&collision::CollisionMesh>,
    speed: f32,
) -> PlayerState {
    let Some(world) = world else {
        return step_flat(state, command, dt, speed);
    };
    let mut next = *state;
    next.yaw = command.yaw;
    next.pitch = command.pitch.clamp(-MAX_PITCH, MAX_PITCH);

    let (sin, cos) = command.yaw.sin_cos();
    let (forward, right) = (axis(command.forward), axis(command.right));
    let mut x = sin * forward - cos * right;
    let mut z = cos * forward + sin * right;
    let length = (x * x + z * z).sqrt();
    if length > 1.0 {
        x /= length;
        z /= length;
    }
    next.velocity[0] = x * speed;
    next.velocity[2] = z * speed;
    if state.grounded && command.buttons & JUMP != 0 {
        next.velocity[1] = JUMP_SPEED;
        next.grounded = false;
    } else if !state.grounded {
        next.velocity[1] -= GRAVITY * dt;
    }

    // Horizontal, par petits pas (pas plus d'un demi-rayon) pour ne pas
    // traverser un mur fin ; après chaque pas, la capsule est repoussée
    // hors des murs.
    let (dx, dz) = (next.velocity[0] * dt, next.velocity[2] * dt);
    let distance = (dx * dx + dz * dz).sqrt();
    let steps = ((distance / (RADIUS * 0.5)).ceil() as u32).clamp(1, 16);
    for _ in 0..steps {
        next.position[0] += dx / steps as f32;
        next.position[2] += dz / steps as f32;
        push_out_of_walls(world, &mut next.position);
    }

    // Vertical.
    let [px, py, pz] = next.position;
    let fall = next.velocity[1] * dt;
    if next.velocity[1] > 0.0 {
        // Montée : plafond au-dessus de la tête ?
        let head = [px, py + HEIGHT, pz];
        match world.raycast(head, [0.0, 1.0, 0.0], fall) {
            Some(hit) => {
                next.position[1] = py + hit.distance;
                next.velocity[1] = 0.0;
            }
            None => next.position[1] = py + fall,
        }
        next.grounded = false;
    } else {
        // Descente ou marche : sol sous les pieds, cherché depuis la hauteur
        // d'une marche (pour les monter) jusqu'à la chute de ce pas (plus un
        // peu, au sol, pour coller aux descentes).
        let reach = STEP_HEIGHT - fall + if state.grounded { SNAP } else { 0.0 };
        let from = [px, py + STEP_HEIGHT, pz];
        match world.raycast(from, [0.0, -1.0, 0.0], reach) {
            Some(hit) if world.walkable(&hit, WALKABLE) => {
                next.position[1] = py + STEP_HEIGHT - hit.distance;
                next.velocity[1] = 0.0;
                next.grounded = true;
            }
            // Surface où l'on ne tient pas (règle « No Walk »), sous les
            // pieds : on glisse dessus au lieu de la traverser. Les pentes
            // trop raides restent à la chute et à la poussée des murs.
            Some(hit)
                if hit.distance >= STEP_HEIGHT - SLIDE_TOLERANCE
                    && world.flags()[hit.triangle as usize] & collision::flags::NO_WALK != 0 =>
            {
                slide(world, &mut next, hit, py + STEP_HEIGHT - hit.distance, dt);
            }
            _ => {
                next.position[1] = py + fall;
                next.grounded = false;
            }
        }
    }
    next
}

/// Glissade sur une surface où l'on ne tient pas, posée à la hauteur
/// `surface` : la gravité projetée sur son plan accélère le joueur vers le
/// bas de la pente. `velocity[1]` porte la vitesse verticale de la
/// glissade d'un pas à l'autre ; la part horizontale en découle.
fn slide(
    world: &collision::CollisionMesh,
    next: &mut PlayerState,
    hit: collision::RayHit,
    surface: f32,
    dt: f32,
) {
    let [nx, ny, nz] = hit.normal;
    let tilt = 1.0 - ny * ny;
    next.grounded = false;
    if tilt < 1e-4 {
        // Presque à plat : rien ne fait glisser, on reste posé.
        next.position[1] = surface;
        next.velocity[1] = 0.0;
        return;
    }
    // Gravité projetée : composante verticale −G·(1 − ny²).
    let vy = (next.velocity[1].min(0.0) - GRAVITY * tilt * dt).max(-MAX_SLIDE);
    let along = -vy * ny / tilt;
    let (dx, dz) = (along * nx * dt, along * nz * dt);
    next.position[0] += dx;
    next.position[2] += dz;
    push_out_of_walls(world, &mut next.position);
    // Hauteur de la surface au point de départ : plus bas sur la pente, elle
    // est retrouvée au pas suivant par le rayon vers le sol.
    next.position[1] = surface;
    next.velocity[1] = vy;
}

/// Vol libre (bac à sable hors ligne, pour se placer sur une carte) : pas de
/// gravité, saut pour monter, [`DESCEND`] pour descendre, collisions avec
/// les murs, sols et plafonds. Renvoie aussi `true` quand le joueur se pose
/// (descente bloquée par un sol) : le vol s'arrête alors.
pub fn step_fly(
    state: &PlayerState,
    command: &Command,
    dt: f32,
    world: &collision::CollisionMesh,
) -> (PlayerState, bool) {
    let mut next = *state;
    next.yaw = command.yaw;
    next.pitch = command.pitch.clamp(-MAX_PITCH, MAX_PITCH);
    let (sin, cos) = command.yaw.sin_cos();
    let (forward, right) = (axis(command.forward), axis(command.right));
    let mut x = sin * forward - cos * right;
    let mut z = cos * forward + sin * right;
    let length = (x * x + z * z).sqrt();
    if length > 1.0 {
        x /= length;
        z /= length;
    }
    let up = f32::from(u8::from(command.buttons & JUMP != 0))
        - f32::from(u8::from(command.buttons & DESCEND != 0));
    next.velocity = [x * FLY_SPEED, up * FLY_CLIMB, z * FLY_SPEED];
    next.grounded = false;

    let (dx, dz) = (next.velocity[0] * dt, next.velocity[2] * dt);
    let distance = (dx * dx + dz * dz).sqrt();
    let steps = ((distance / (RADIUS * 0.5)).ceil() as u32).clamp(1, 16);
    for _ in 0..steps {
        next.position[0] += dx / steps as f32;
        next.position[2] += dz / steps as f32;
        push_out_of_walls(world, &mut next.position);
    }

    let [px, py, pz] = next.position;
    let rise = next.velocity[1] * dt;
    let mut landed = false;
    if rise > 0.0 {
        match world.raycast([px, py + HEIGHT, pz], [0.0, 1.0, 0.0], rise) {
            Some(hit) => next.position[1] = py + hit.distance,
            None => next.position[1] = py + rise,
        }
    } else if rise < 0.0 {
        // Sol sous les pieds : on se pose.
        match world.raycast([px, py + 0.01, pz], [0.0, -1.0, 0.0], -rise + 0.01) {
            Some(hit) if world.walkable(&hit, WALKABLE) => {
                next.position[1] = py + 0.01 - hit.distance;
                next.velocity[1] = 0.0;
                next.grounded = true;
                landed = true;
            }
            Some(hit) => next.position[1] = py + 0.01 - hit.distance,
            None => next.position[1] = py + rise,
        }
    }
    (next, landed)
}

/// Repousse horizontalement la capsule hors des triangles qu'elle touche,
/// au-dessus de la hauteur d'une marche (le bas est le domaine du sol et des
/// marches). Quelques passes, pour les coins.
fn push_out_of_walls(world: &collision::CollisionMesh, position: &mut [f32; 3]) {
    // Sphères le long de la capsule, de la hauteur de marche au sommet.
    let low = STEP_HEIGHT + RADIUS;
    let high = HEIGHT - RADIUS;
    let centers = [low, (low + high) * 0.5, high];
    for _ in 0..4 {
        let [x, y, z] = *position;
        let area = collision::Aabb {
            min: [x - RADIUS, y + STEP_HEIGHT, z - RADIUS],
            max: [x + RADIUS, y + HEIGHT, z + RADIUS],
        };
        let mut push = [0.0f32; 2];
        world.for_each_near(area, |[a, b, c]| {
            for height in centers {
                let center = [x + push[0], y + height, z + push[1]];
                let q = collision::closest_point_on_triangle(center, a, b, c);
                let (hx, hz) = (center[0] - q[0], center[2] - q[2]);
                let hd = (hx * hx + hz * hz).sqrt();
                let dy = center[1] - q[1];
                // Contact par le côté seulement (un sol ou un plafond touché
                // par le dessus ou le dessous ne repousse pas sur le côté).
                if hd < 1e-6 || (hd * hd + dy * dy) >= RADIUS * RADIUS || dy.abs() > hd {
                    continue;
                }
                let depth = RADIUS - (hd * hd + dy * dy).sqrt();
                push[0] += hx / hd * depth;
                push[1] += hz / hd * depth;
            }
        });
        if push == [0.0, 0.0] {
            break;
        }
        position[0] += push[0];
        position[2] += push[1];
    }
}

/// Rejoue `commands` (dans l'ordre) depuis `state`.
pub fn replay(state: &PlayerState, commands: &[Command], dt: f32) -> PlayerState {
    commands
        .iter()
        .fold(*state, |state, command| step(&state, command, dt))
}

/// Comme [`replay`], dans la géométrie de collision `world`.
pub fn replay_in(
    state: &PlayerState,
    commands: &[Command],
    dt: f32,
    world: Option<&collision::CollisionMesh>,
) -> PlayerState {
    commands
        .iter()
        .fold(*state, |state, command| step_in(&state, command, dt, world))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 0.016;

    fn command(sequence: u32, forward: i8, right: i8, yaw: f32) -> Command {
        Command {
            sequence,
            forward,
            right,
            yaw,
            ..Command::default()
        }
    }

    #[test]
    fn walks_forward_along_the_view_at_move_speed() {
        let start = PlayerState::at([0.0, 0.0, 0.0]);
        let one_second: Vec<Command> = (0..125).map(|i| command(i, 127, 0, 0.0)).collect();
        let end = replay(&start, &one_second, 0.008);
        assert!(
            (end.position[2] - MOVE_SPEED).abs() < 1e-3,
            "{:?}",
            end.position
        );
        assert!(end.position[0].abs() < 1e-5);
        // Vers la droite à lacet 0 : −X.
        let right = step(&start, &command(0, 0, 127, 0.0), 1.0);
        assert!(
            (right.position[0] + MOVE_SPEED).abs() < 1e-4,
            "{:?}",
            right.position
        );
    }

    #[test]
    fn diagonal_is_not_faster() {
        let start = PlayerState::at([0.0, 0.0, 0.0]);
        let diagonal = step(&start, &command(0, 127, 127, 0.3), 1.0);
        let speed = (diagonal.position[0].powi(2) + diagonal.position[2].powi(2)).sqrt();
        assert!((speed - MOVE_SPEED).abs() < 1e-3, "{speed}");
    }

    #[test]
    fn jumps_and_lands() {
        let mut state = PlayerState::at([0.0, 0.0, 0.0]);
        let jump = Command {
            buttons: JUMP,
            ..Command::default()
        };
        state = step(&state, &jump, DT);
        assert!(!state.grounded && state.position[1] > 0.0);
        let mut peak: f32 = 0.0;
        for _ in 0..200 {
            state = step(&state, &Command::default(), DT);
            peak = peak.max(state.position[1]);
        }
        assert!(state.grounded && state.position[1] == GROUND);
        // v²/2g ≈ 1,04 m.
        assert!((0.9..1.2).contains(&peak), "sommet à {peak} m");
    }

    #[test]
    fn same_commands_give_the_same_result() {
        let commands: Vec<Command> = (0..300)
            .map(|i| Command {
                sequence: i,
                forward: (i % 255) as i8,
                right: (i * 7 % 255) as i8,
                buttons: if i % 50 == 0 { JUMP } else { 0 },
                yaw: i as f32 * 0.01,
                pitch: 0.2,
                seen: 0,
            })
            .collect();
        let start = PlayerState::at([1.0, 0.0, -2.0]);
        assert_eq!(replay(&start, &commands, DT), replay(&start, &commands, DT));
    }

    /// Boîte fermée (12 triangles, faces vers l'extérieur) de `min` à `max`.
    fn boxed(
        vertices: &mut Vec<[f32; 3]>,
        triangles: &mut Vec<[u32; 3]>,
        min: [f32; 3],
        max: [f32; 3],
    ) {
        let base = vertices.len() as u32;
        for i in 0..8 {
            vertices.push([
                if i & 1 == 0 { min[0] } else { max[0] },
                if i & 2 == 0 { min[1] } else { max[1] },
                if i & 4 == 0 { min[2] } else { max[2] },
            ]);
        }
        // (bas, haut, -x, +x, -z, +z), sens trigonométrique vu de dehors.
        for [a, b, c, d] in [
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 4, 6, 2],
            [1, 3, 7, 5],
            [0, 2, 3, 1],
            [4, 5, 7, 6],
        ] {
            triangles.push([base + a, base + b, base + c]);
            triangles.push([base + a, base + c, base + d]);
        }
    }

    /// Un sol (dalle de 40 × 40 m, dessus à y = 0), un mur à z = 5, une
    /// marche de 0,3 m vers −x et un plafond bas vers +x.
    fn arena() -> collision::CollisionMesh {
        let (mut v, mut t) = (Vec::new(), Vec::new());
        boxed(&mut v, &mut t, [-20.0, -1.0, -20.0], [20.0, 0.0, 20.0]);
        boxed(&mut v, &mut t, [-20.0, 0.0, 5.0], [20.0, 4.0, 6.0]);
        boxed(&mut v, &mut t, [-20.0, 0.0, -4.0], [-3.0, 0.3, 4.0]);
        boxed(&mut v, &mut t, [3.0, 2.2, -4.0], [20.0, 3.0, 4.0]);
        collision::CollisionMesh::new(v, t)
    }

    fn run(
        world: &collision::CollisionMesh,
        start: PlayerState,
        command: Command,
        steps: u32,
    ) -> PlayerState {
        (0..steps).fold(start, |s, i| {
            step_in(
                &s,
                &Command {
                    sequence: i,
                    ..command
                },
                DT,
                Some(world),
            )
        })
    }

    #[test]
    fn stands_on_the_floor_and_falls_onto_it() {
        let world = arena();
        let standing = run(
            &world,
            PlayerState::at([0.0, 0.0, 0.0]),
            Command::default(),
            50,
        );
        assert!(
            standing.grounded && standing.position[1].abs() < 1e-5,
            "{standing:?}"
        );
        let mut high = PlayerState::at([0.0, 3.0, 0.0]);
        high.grounded = false;
        let landed = run(&world, high, Command::default(), 200);
        assert!(
            landed.grounded && landed.position[1].abs() < 1e-5,
            "{landed:?}"
        );
    }

    #[test]
    fn walls_stop_the_player_at_its_radius() {
        let world = arena();
        // Vers +Z (lacet 0) pendant 2 s : le mur commence à z = 5.
        let forward = Command {
            forward: 127,
            ..Command::default()
        };
        let end = run(&world, PlayerState::at([0.0, 0.0, 0.0]), forward, 125);
        assert!(end.position[2] <= 5.0 - RADIUS + 1e-3, "{:?}", end.position);
        assert!(end.position[2] > 5.0 - RADIUS - 0.05, "{:?}", end.position);
        // En biais : le joueur glisse le long du mur.
        let slanted = Command {
            forward: 127,
            yaw: 0.5,
            ..Command::default()
        };
        let slid = run(&world, PlayerState::at([0.0, 0.0, 3.0]), slanted, 60);
        assert!(
            slid.position[0] > 1.0 && slid.position[2] <= 5.0 - RADIUS + 1e-3,
            "{:?}",
            slid.position
        );
    }

    /// Rampe de 20 m de large, pente de 20° descendant vers +X, de x = −10
    /// (y ≈ 3,6) à x = 10 (y = −3,6), avec une règle donnée.
    fn ramp(rule: u8) -> collision::CollisionMesh {
        let drop = 10.0 * 20f32.to_radians().tan();
        let vertices = vec![
            [-10.0, drop, -10.0],
            [10.0, -drop, -10.0],
            [10.0, -drop, 10.0],
            [-10.0, drop, 10.0],
        ];
        // Faces vers le haut (sens trigonométrique vu d'en haut).
        collision::CollisionMesh::with_flags(vertices, vec![[0, 3, 2], [0, 2, 1]], vec![rule; 2])
    }

    #[test]
    fn no_walk_surfaces_make_the_player_slide() {
        let height = |x: f32| -x * 20f32.to_radians().tan();
        let mut start = PlayerState::at([0.0, 1.0, 0.0]);
        start.grounded = false;
        // Sans règle, la pente de 20° se tient.
        let walk = run(&ramp(0), start, Command::default(), 100);
        assert!(walk.grounded, "{walk:?}");
        assert!(walk.position[0].abs() < 1e-4, "{walk:?}");
        // « No Walk » : posé dessus sans la traverser, jamais debout, et
        // emporté vers le bas de la pente.
        let world = ramp(collision::flags::NO_WALK);
        let mut state = start;
        let mut lowest_gap = f32::MAX;
        for _ in 0..60 {
            state = step_in(&state, &Command::default(), DT, Some(&world));
            if state.position[0] < 9.0 {
                lowest_gap = lowest_gap.min(state.position[1] - height(state.position[0]));
                assert!(!state.grounded, "{state:?}");
            }
        }
        assert!(lowest_gap > -0.2, "traverse la surface de {lowest_gap}");
        assert!(
            state.position[0] > 2.0,
            "glisse vers +X : {:?}",
            state.position
        );
        // On ne saute pas depuis une surface « No Walk ».
        let jump = Command {
            buttons: JUMP,
            ..Command::default()
        };
        let mut on = start;
        for _ in 0..30 {
            on = step_in(&on, &jump, DT, Some(&world));
        }
        assert!(on.velocity[1] <= 0.0, "{on:?}");
    }

    #[test]
    fn climbs_steps_and_hits_ceilings() {
        let world = arena();
        // Vers −X (droite à lacet 0 : −X) : marche de 0,3 m à x = −3.
        let right = Command {
            right: 127,
            ..Command::default()
        };
        let up = run(&world, PlayerState::at([0.0, 0.0, 0.0]), right, 100);
        assert!(
            up.grounded && (up.position[1] - 0.3).abs() < 1e-4,
            "{:?}",
            up.position
        );
        // Saut sous le plafond bas (dessous à 2,2 m) vers +X : la tête s'y
        // cogne, le joueur retombe.
        let mut state = PlayerState::at([5.0, 0.0, 0.0]);
        let jump = Command {
            buttons: JUMP,
            ..Command::default()
        };
        state = step_in(&state, &jump, DT, Some(&world));
        let mut peak: f32 = 0.0;
        for _ in 0..100 {
            state = step_in(&state, &Command::default(), DT, Some(&world));
            peak = peak.max(state.position[1]);
        }
        assert!(peak <= 2.2 - HEIGHT + 1e-3, "sommet {peak}");
        assert!(state.grounded, "{state:?}");
    }

    #[test]
    fn flying_climbs_moves_fast_and_lands() {
        let world = arena();
        let mut state = PlayerState::at([0.0, 0.0, 0.0]);
        let up = Command {
            buttons: JUMP,
            ..Command::default()
        };
        for _ in 0..15 {
            state = step_fly(&state, &up, DT, &world).0;
        }
        assert!(
            (state.position[1] - 15.0 * DT * FLY_CLIMB).abs() < 1e-3,
            "{state:?}"
        );
        // Vol vers le mur (z = 5) : arrêté à son rayon, même en l'air.
        let forward = Command {
            forward: 127,
            ..Command::default()
        };
        for _ in 0..60 {
            state = step_fly(&state, &forward, DT, &world).0;
        }
        assert!(state.position[2] <= 5.0 - RADIUS + 1e-3, "{state:?}");
        // Descente jusqu'au sol : posé.
        let down = Command {
            buttons: DESCEND,
            ..Command::default()
        };
        let mut landed = false;
        for _ in 0..200 {
            let (next, done) = step_fly(&state, &down, DT, &world);
            state = next;
            if done {
                landed = true;
                break;
            }
        }
        assert!(
            landed && state.grounded && state.position[1].abs() < 1e-4,
            "{state:?}"
        );
    }

    #[test]
    fn collisions_are_deterministic() {
        let world = arena();
        let commands: Vec<Command> = (0..400)
            .map(|i| Command {
                sequence: i,
                forward: (i * 13 % 255) as i8,
                right: (i * 7 % 255) as i8,
                buttons: if i % 60 == 0 { JUMP } else { 0 },
                yaw: i as f32 * 0.02,
                pitch: 0.0,
                seen: 0,
            })
            .collect();
        let start = PlayerState::at([0.0, 0.0, 0.0]);
        let a = replay_in(&start, &commands, DT, Some(&world));
        let rebuilt = collision::CollisionMesh::from_bytes(&world.to_bytes()).unwrap();
        let b = replay_in(&start, &commands, DT, Some(&rebuilt));
        assert_eq!(a, b);
    }

    #[test]
    fn commands_round_trip_and_reject_nan() {
        let original = Command {
            sequence: 42,
            forward: -127,
            right: 64,
            buttons: JUMP,
            yaw: -1.5,
            pitch: 0.25,
            seen: 70_000,
        };
        assert_eq!(Command::from_bytes(&original.to_bytes()), Some(original));
        let mut broken = original.to_bytes();
        broken[7..11].copy_from_slice(&f32::NAN.to_le_bytes());
        assert_eq!(Command::from_bytes(&broken), None);
    }
}
