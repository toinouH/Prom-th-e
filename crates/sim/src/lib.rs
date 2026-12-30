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

pub mod abilities;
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
pub const STEP_HEIGHT: f32 = 0.5;
/// En l'air, bord rattrapé de justesse, au-dessus des pieds (m). Le jeu porte le
/// corps à cette hauteur au-dessus des pieds : ce qui est plus bas passe dessous.
pub const LEDGE: f32 = 0.5;
/// Rayon du cercle où les pieds cherchent un appui (m), dans le même réglage.
pub const FOOTING: f32 = 0.45;
/// Une surface dont la normale a une composante verticale au moins égale
/// est un sol (pente de 45° au plus).
pub const WALKABLE: f32 = 0.7;
/// Vitesse verticale maximale d'une glissade (m/s).
pub const MAX_SLIDE: f32 = 20.0;
/// Distance sous les pieds à laquelle un joueur au sol reste collé au sol
/// (descente de marches et de pentes sans décoller).
pub const SNAP: f32 = 0.3;

/// Bouton : saut (en vol : monter).
pub const JUMP: u8 = 1;
/// Bouton : descendre (en vol).
pub const DESCEND: u8 = 2;
/// Bouton : courir (héros qui savent le faire, voir [`heroes`]).
pub const SPRINT: u8 = 16;
/// Bouton : s'accroupir (tant qu'il est tenu).
pub const CROUCH: u8 = 64;
/// Vitesse au sol accroupi, en m/s : celle pour laquelle sont faites les
/// animations du jeu.
pub const CROUCH_SPEED: f32 = 3.0;
/// De combien baissent la tête et les yeux une fois accroupi, en mètres.
pub const CROUCH_DROP: f32 = 0.5;
/// Durée pour s'accroupir ou se relever, en secondes.
pub const CROUCH_TIME: f32 = 0.15;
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
    /// 0 : debout, 1 : accroupi ; entre les deux : en train de le faire.
    pub crouch: f32,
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

    /// Hauteur du corps, des pieds au sommet du crâne.
    pub fn height(&self) -> f32 {
        HEIGHT - CROUCH_DROP * self.crouch
    }

    /// Avance d'un pas vers la position accroupie ou debout. Sous un plafond
    /// bas, on ne se relève pas.
    fn bend(&mut self, wanted: bool, dt: f32, world: Option<&collision::CollisionMesh>) {
        let part = dt / CROUCH_TIME;
        if wanted {
            self.crouch = (self.crouch + part).min(1.0);
        } else if self.crouch > 0.0 {
            let mut taller = *self;
            taller.crouch = (self.crouch - part).max(0.0);
            let rise = taller.height() - self.height();
            let blocked = world
                .is_some_and(|world| headroom(world, self.position, self.height(), rise).is_some());
            if !blocked {
                *self = taller;
            }
        }
    }

    /// Vitesse permise au sol ; en l'air, l'élan est gardé.
    fn pace(&self, speed: f32) -> f32 {
        if self.grounded && self.crouch > 0.5 {
            speed.min(CROUCH_SPEED)
        } else {
            speed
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

/// Direction horizontale demandée, de longueur 1 au plus.
fn heading(command: &Command) -> (f32, f32) {
    let (sin, cos) = command.yaw.sin_cos();
    let (forward, right) = (axis(command.forward), axis(command.right));
    let mut x = sin * forward - cos * right;
    let mut z = cos * forward + sin * right;
    let length = (x * x + z * z).sqrt();
    if length > 1.0 {
        x /= length;
        z /= length;
    }
    (x, z)
}

/// Avance la simulation d'un pas de `dt` secondes avec `command`.
pub fn step(state: &PlayerState, command: &Command, dt: f32) -> PlayerState {
    step_flat(state, command, dt, MOVE_SPEED)
}

fn step_flat(state: &PlayerState, command: &Command, dt: f32, speed: f32) -> PlayerState {
    let mut next = *state;
    next.yaw = command.yaw;
    next.pitch = command.pitch.clamp(-MAX_PITCH, MAX_PITCH);
    next.bend(command.buttons & CROUCH != 0, dt, None);
    let speed = next.pace(speed);

    // Déplacement horizontal : direction normalisée, vitesse constante au sol
    // comme en l'air (pas encore d'inertie ni de contrôle aérien réduit).
    let (x, z) = heading(command);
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
    next.bend(command.buttons & CROUCH != 0, dt, Some(world));
    let speed = next.pace(speed);
    let height = next.height();

    let (x, z) = heading(command);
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
        advance(
            world,
            &mut next.position,
            height,
            dx / steps as f32,
            dz / steps as f32,
        );
    }

    // Vertical.
    let [px, py, pz] = next.position;
    let fall = next.velocity[1] * dt;
    let caught = (!state.grounded && (-JUMP_SPEED..=0.0).contains(&next.velocity[1]))
        .then(|| ledge(world, next.position, height, [x, z]))
        .flatten();
    if let Some(top) = caught {
        // Presque sur un bord : on y monte au lieu de glisser à côté.
        next.position[1] = (py + JUMP_SPEED * dt).min(top);
        next.velocity[1] = 0.0;
        next.grounded = false;
    } else if next.velocity[1] > 0.0 {
        // Montée : plafond au-dessus de la tête ?
        match headroom(world, next.position, height, fall) {
            Some(room) => {
                next.position[1] = py + room;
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
            // Surface où l'on ne tient pas (règle « No Walk » ou pente trop
            // raide) : on glisse dessus au lieu de la traverser, sans jamais
            // la remonter.
            Some(hit) => {
                let surface = py + STEP_HEIGHT - hit.distance;
                slide(world, &mut next, hit, surface.min(py), dt);
            }
            _ => {
                next.position[1] = py + fall;
                next.grounded = false;
            }
        }
    }
    next
}

/// Hauteur d'un bord où monter : on avance vers lui (`toward`), les pieds sont
/// juste en dessous, le corps n'est pas encore au-dessus, et on y tient debout.
fn ledge(
    world: &collision::CollisionMesh,
    [x, y, z]: [f32; 3],
    height: f32,
    toward: [f32; 2],
) -> Option<f32> {
    let length = toward[0].hypot(toward[1]);
    if length < 1e-3 {
        return None;
    }
    let ahead = FOOTING / length;
    let (ax, az) = (x + toward[0] * ahead, z + toward[1] * ahead);
    let hit = world.raycast([ax, y + LEDGE, az], [0.0, -1.0, 0.0], LEDGE - 0.02)?;
    let top = y + LEDGE - hit.distance;
    let free = world.walkable(&hit, WALKABLE)
        && headroom(world, [x, y, z], height, top - y).is_none()
        && obstacle(world, [x, top, z], [ax, top, az], height).is_none();
    // Un sol déjà sous les pieds : rien à rattraper.
    let under = world.raycast(
        [x, y + STEP_HEIGHT, z],
        [0.0, -1.0, 0.0],
        STEP_HEIGHT + SNAP,
    );
    (free && under.is_none()).then_some(top)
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
    let from = next.position;
    let height = next.height();
    advance(world, &mut next.position, height, dx, dz);
    let (mx, mz) = (next.position[0] - from[0], next.position[2] - from[2]);
    if mx * dx + mz * dz < 0.1 * (dx * dx + dz * dz) {
        // Coincé dans un creux : posé, pour pouvoir en sortir d'un saut.
        next.position[1] = surface;
        next.velocity[1] = 0.0;
        next.grounded = true;
        return;
    }
    // Hauteur de la surface au point de départ : plus bas sur la pente, elle
    // est retrouvée au pas suivant par le rayon vers le sol.
    next.position[1] = surface;
    next.velocity[1] = vy;
}

/// Petits pas sans avancer, au plus, pour contourner un obstacle étroit.
const AROUND: u32 = 8;

/// Bond instantané de `distance` mètres à l'horizontale : dans la direction du
/// déplacement, sinon devant soi. Il monte les marches et suit les pentes où
/// l'on marche, s'arrête aux murs et annule la chute en cours.
fn dash(
    state: &PlayerState,
    command: &Command,
    distance: f32,
    world: Option<&collision::CollisionMesh>,
) -> PlayerState {
    let mut next = *state;
    next.velocity[1] = 0.0;
    let (x, z) = heading(command);
    let length = (x * x + z * z).sqrt();
    let (x, z) = if length > 1e-3 {
        (x / length, z / length)
    } else {
        let (sin, cos) = command.yaw.sin_cos();
        (sin, cos)
    };
    let Some(world) = world else {
        next.position[0] += x * distance;
        next.position[2] += z * distance;
        return next;
    };
    let height = next.height();
    let steps = (distance / (RADIUS * 0.25)).ceil().max(1.0);
    let part = distance / steps;
    // Dernier endroit où l'on tient : un bond ne finit pas sur une face raide.
    let mut held = next;
    let mut stuck = 0;
    for _ in 0..steps as u32 {
        let from = next.position;
        advance(world, &mut next.position, height, x * part, z * part);
        let (dx, dz) = (next.position[0] - from[0], next.position[2] - from[2]);
        if dx * x + dz * z >= 0.1 * part {
            stuck = 0;
        } else {
            // Pris de face par un poteau, on le contourne ; par un mur, non.
            stuck += 1;
            if stuck > AROUND || dx.hypot(dz) < 0.1 * part {
                break;
            }
        }
        let [px, py, pz] = next.position;
        // Parti du sol, il s'y repose dès qu'il le retrouve.
        let reach = STEP_HEIGHT + if state.grounded { SNAP } else { 0.0 };
        match world.raycast([px, py + STEP_HEIGHT, pz], [0.0, -1.0, 0.0], reach) {
            Some(hit) if world.walkable(&hit, WALKABLE) => {
                next.position[1] = py + STEP_HEIGHT - hit.distance;
                next.grounded = true;
            }
            // Face trop raide : le bord d'une marche se franchit. Une vraie
            // pente finit par monter jusqu'au corps, et l'arrête.
            Some(hit) if hit.distance < STEP_HEIGHT => continue,
            _ => next.grounded = false,
        }
        held = next;
    }
    // Fini à cheval sur un bord : dessus.
    if !held.grounded
        && let Some(top) = ledge(world, held.position, height, [x, z])
    {
        let mut on = held.position;
        on[1] = top;
        advance(world, &mut on, height, x * FOOTING, z * FOOTING);
        let hit = world.raycast([on[0], top + 0.1, on[2]], [0.0, -1.0, 0.0], 0.2);
        if hit.is_some_and(|hit| world.walkable(&hit, WALKABLE)) {
            held.position = on;
            held.grounded = true;
        }
    }
    held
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
    next.bend(false, dt, Some(world));
    let height = next.height();
    let (x, z) = heading(command);
    let up = f32::from(u8::from(command.buttons & JUMP != 0))
        - f32::from(u8::from(command.buttons & DESCEND != 0));
    next.velocity = [x * FLY_SPEED, up * FLY_CLIMB, z * FLY_SPEED];
    next.grounded = false;

    let (dx, dz) = (next.velocity[0] * dt, next.velocity[2] * dt);
    let distance = (dx * dx + dz * dz).sqrt();
    let steps = ((distance / (RADIUS * 0.5)).ceil() as u32).clamp(1, 16);
    for _ in 0..steps {
        advance(
            world,
            &mut next.position,
            height,
            dx / steps as f32,
            dz / steps as f32,
        );
    }

    let [px, py, pz] = next.position;
    let rise = next.velocity[1] * dt;
    let mut landed = false;
    if rise > 0.0 {
        next.position[1] = py + headroom(world, next.position, height, rise).unwrap_or(rise);
    } else if rise < 0.0 {
        // Sol sous les pieds : on se pose.
        // Cherché depuis la hauteur d'une marche : en avançant, les pieds ont
        // pu entrer un peu dans une pente.
        let from = [px, py + STEP_HEIGHT, pz];
        match world.raycast(from, [0.0, -1.0, 0.0], STEP_HEIGHT - rise) {
            Some(hit) if world.walkable(&hit, WALKABLE) => {
                next.position[1] = py + STEP_HEIGHT - hit.distance;
                next.velocity[1] = 0.0;
                next.grounded = true;
                landed = true;
            }
            Some(hit) => next.position[1] = (py + STEP_HEIGHT - hit.distance).min(py),
            None => next.position[1] = py + rise,
        }
    }
    (next, landed)
}

/// Déplace le joueur à l'horizontale d'un petit pas, sans le laisser entrer
/// dans une surface : les murs repoussent la capsule, et ce qui passerait
/// quand même (rocher en pente, coin) arrête le pas ou le dévie le long de
/// l'obstacle.
fn advance(
    world: &collision::CollisionMesh,
    position: &mut [f32; 3],
    height: f32,
    dx: f32,
    dz: f32,
) {
    let from = *position;
    let moved = |dx: f32, dz: f32| {
        let mut to = [from[0] + dx, from[1], from[2] + dz];
        push_out_of_walls(world, &mut to, height);
        to
    };
    let to = moved(dx, dz);
    let Some(normal) = obstacle(world, from, to, height) else {
        *position = to;
        return;
    };
    if inside(world, from, height).is_some() {
        // Déjà dans une surface (apparition, serveur) : laisser sortir.
        *position = to;
        return;
    }
    let flat = (normal[0] * normal[0] + normal[2] * normal[2]).sqrt();
    let along = if flat > 1e-3 {
        let (nx, nz) = (normal[0] / flat, normal[2] / flat);
        let into = dx * nx + dz * nz;
        [dx - into * nx, dz - into * nz]
    } else {
        [0.0; 2]
    };
    for [dx, dz] in [along, [dx, 0.0], [0.0, dz]] {
        if dx * dx + dz * dz < 1e-10 {
            continue;
        }
        let to = moved(dx, dz);
        if obstacle(world, from, to, height).is_none() {
            *position = to;
            return;
        }
    }
}

/// Ce qui empêche d'aller de `from` à `to` : une surface entre les deux, ou
/// une surface qui se retrouverait dans le corps. Renvoie sa normale.
fn obstacle(
    world: &collision::CollisionMesh,
    from: [f32; 3],
    to: [f32; 3],
    height: f32,
) -> Option<[f32; 3]> {
    let path = [0, 1, 2].map(|k| to[k] - from[k]);
    let length = (path[0] * path[0] + path[2] * path[2]).sqrt();
    let middle = [from[0], from[1] + height * 0.5, from[2]];
    world
        .raycast(middle, path, length)
        .map(|hit| hit.normal)
        .or_else(|| inside(world, to, height))
}

/// Marge sous la tête d'où l'on cherche les plafonds : une tête qui touche
/// déjà un plafond ne doit pas le manquer pour un arrondi.
const HEADROOM: f32 = 0.03;

/// Montée possible avant le plafond, s'il y en a un à moins de `rise`.
fn headroom(
    world: &collision::CollisionMesh,
    feet: [f32; 3],
    height: f32,
    rise: f32,
) -> Option<f32> {
    let from = [feet[0], feet[1] + height - HEADROOM, feet[2]];
    let hit = world.raycast(from, [0.0, 1.0, 0.0], HEADROOM + rise)?;
    Some((hit.distance - HEADROOM).max(0.0))
}

/// Surface qui coupe l'axe du corps, entre la hauteur d'une marche et la
/// tête (un peu en dessous : la tête peut toucher un plafond).
fn inside(world: &collision::CollisionMesh, [x, y, z]: [f32; 3], height: f32) -> Option<[f32; 3]> {
    let top = [x, y + height - HEADROOM, z];
    let length = height - HEADROOM - STEP_HEIGHT;
    let hit = world.raycast(top, [0.0, -1.0, 0.0], length)?;
    Some(hit.normal)
}

/// Repousse horizontalement la capsule hors des triangles qu'elle touche,
/// au-dessus de la hauteur d'une marche (le bas est le domaine du sol et des
/// marches). Quelques passes, pour les coins.
fn push_out_of_walls(world: &collision::CollisionMesh, position: &mut [f32; 3], size: f32) {
    // Sphères le long de la capsule, de la hauteur de marche au sommet.
    let low = STEP_HEIGHT + RADIUS;
    let high = size - RADIUS;
    let centers = [low, (low + high) * 0.5, high];
    for _ in 0..4 {
        let [x, y, z] = *position;
        let area = collision::Aabb {
            min: [x - RADIUS, y + STEP_HEIGHT, z - RADIUS],
            max: [x + RADIUS, y + size, z + RADIUS],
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

    /// Un saut qui manque un bord de justesse y monte ; trop bas, trop vite ou
    /// sans avancer, on retombe à côté.
    #[test]
    fn a_near_miss_climbs_the_ledge() {
        let (mut v, mut t) = (Vec::new(), Vec::new());
        boxed(&mut v, &mut t, [-20.0, -1.0, -20.0], [20.0, 0.0, 20.0]);
        boxed(&mut v, &mut t, [-20.0, 0.0, 2.0], [20.0, 2.0, 20.0]);
        let world = collision::CollisionMesh::new(v, t);
        let ahead = Command {
            forward: 127,
            ..Command::default()
        };
        let falls = |feet: f32, speed: f32, command: Command| {
            let mut state = PlayerState::at([0.0, feet, 2.0 - RADIUS]);
            state.velocity[1] = speed;
            state.grounded = false;
            run(&world, state, command, 90).position[1]
        };
        assert!((falls(1.5, 0.0, ahead) - 2.0).abs() < 1e-3);
        assert!(falls(1.3, 0.0, ahead) < 0.01);
        assert!(falls(1.5, -9.0, ahead) < 0.01);
        assert!(falls(1.5, 0.0, Command::default()) < 0.01);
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

    /// Rochers bosselés, posés sur le sol : ni la course ni les sauts, dans
    /// tous les sens, ne font entrer dedans.
    #[test]
    fn steep_rocks_are_never_entered() {
        let height = |x: f32, z: f32| {
            let bumps = (x * 1.3).sin() * (z * 1.1).cos() + 0.4 * (x * 2.9 + z * 2.3).sin();
            (bumps * 2.2).max(0.0)
        };
        const SIDE: u32 = 121;
        let at = |i: u32| i as f32 * 0.25 - 15.0;
        let mut vertices = Vec::new();
        let mut triangles = Vec::new();
        for i in 0..SIDE {
            for j in 0..SIDE {
                vertices.push([at(i), height(at(i), at(j)), at(j)]);
                if i > 0 && j > 0 {
                    let (a, b) = ((i - 1) * SIDE + j - 1, i * SIDE + j - 1);
                    triangles.extend([[a, a + 1, b], [b, a + 1, b + 1]]);
                }
            }
        }
        let world = collision::CollisionMesh::new(vertices, triangles);
        for start in 0..60u32 {
            let mut state = PlayerState::at([0.0, 5.0, 0.0]);
            for step in 0..1500u32 {
                let [x, _, z] = state.position;
                // Demi-tour vers le centre près du bord.
                let yaw = if x.abs().max(z.abs()) > 12.0 {
                    (-x).atan2(-z)
                } else {
                    start as f32 + (step / 60) as f32 * 2.4
                };
                let command = Command {
                    forward: 127,
                    yaw,
                    buttons: if step % (17 + start) == 0 { JUMP } else { 0 },
                    ..Command::default()
                };
                state = step_at(&state, &command, DT, Some(&world), MOVE_SPEED * 1.5);
                let [x, y, z] = state.position;
                let ground = world.raycast([x, 20.0, z], [0.0, -1.0, 0.0], 40.0);
                let ground = 20.0 - ground.expect("sol").distance;
                // Au plus une hauteur de marche sous la surface.
                assert!(
                    y >= ground - STEP_HEIGHT - 0.01,
                    "{start} {step} {y} {ground}"
                );
            }
        }
    }

    /// En vol, monter longtemps contre un plafond ne le traverse pas.
    #[test]
    fn flying_never_crosses_a_ceiling() {
        // Beaucoup de hauteurs : le défaut ne tenait qu'à un arrondi.
        for height in (0..200u8).map(|i| 3.0 + f32::from(i) * 0.737) {
            let vertices = vec![
                [-90.0, height, -90.0],
                [90.0, height, -90.0],
                [90.0, height, 90.0],
                [-90.0, height, 90.0],
            ];
            let world = collision::CollisionMesh::new(vertices, vec![[0, 1, 2], [0, 2, 3]]);
            let mut state = PlayerState::at([0.0, height - 2.5, 0.0]);
            for step in 0..300u32 {
                let up = Command {
                    forward: 127,
                    yaw: step as f32 * 0.1,
                    buttons: JUMP,
                    ..Command::default()
                };
                state = step_fly(&state, &up, DT, &world).0;
                assert!(
                    state.position[1] + HEIGHT <= height + 1e-3,
                    "{height} {step}"
                );
            }
        }
    }

    fn crouching(forward: i8) -> Command {
        Command {
            forward,
            buttons: CROUCH,
            ..Command::default()
        }
    }

    #[test]
    fn crouching_is_lower_and_slower_but_keeps_its_speed_in_the_air() {
        let world = arena();
        for world in [None, Some(&world)] {
            let mut state = PlayerState::at([0.0; 3]);
            for _ in 0..30 {
                state = step_in(&state, &crouching(0), DT, world);
            }
            assert_eq!((state.crouch, state.height()), (1.0, HEIGHT - CROUCH_DROP));
            let next = step_in(&state, &crouching(-127), DT, world);
            assert!((next.velocity[2] + CROUCH_SPEED).abs() < 1e-4);
            let mut hop = crouching(-127);
            hop.buttons |= JUMP;
            let up = step_in(&state, &hop, DT, world);
            let next = step_in(&up, &crouching(-127), DT, world);
            assert!(!up.grounded && (next.velocity[2] + MOVE_SPEED).abs() < 1e-4);
            for _ in 0..90 {
                state = step_in(&state, &Command::default(), DT, world);
            }
            assert_eq!(state.crouch, 0.0);
        }
    }

    /// Un passage de 1,5 m de haut : on n'y entre qu'accroupi, et on ne s'y
    /// relève pas.
    #[test]
    fn a_low_passage_needs_crouching_and_forbids_standing_up() {
        let (mut v, mut t) = (Vec::new(), Vec::new());
        boxed(&mut v, &mut t, [-20.0, -1.0, -20.0], [20.0, 0.0, 20.0]);
        boxed(&mut v, &mut t, [-20.0, 1.5, 3.0], [20.0, 4.0, 8.0]);
        let world = collision::CollisionMesh::new(v, t);
        let walk = |mut state: PlayerState, command: Command, steps: u32| {
            for _ in 0..steps {
                state = step_in(&state, &command, DT, Some(&world));
            }
            state
        };
        let upright = Command {
            forward: 127,
            ..Command::default()
        };
        let start = PlayerState::at([0.0; 3]);
        assert!(walk(start, upright, 200).position[2] < 3.0);
        let under = walk(start, crouching(127), 100);
        assert!((4.0..7.0).contains(&under.position[2]), "{under:?}");
        let stuck = walk(under, Command::default(), 60);
        assert!(
            stuck.crouch > 0.5 && stuck.position == under.position,
            "{stuck:?}"
        );
        // Bouton lâché : toujours accroupi, il ressort et se relève.
        let out = walk(stuck, upright, 200);
        assert!(out.position[2] > 8.0 && out.crouch == 0.0, "{out:?}");
    }
}
