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
pub mod bomb;
pub mod collision;
pub mod combat;
pub mod heroes;
pub mod mover;

use mover::{Hold, Mover};

/// Vitesse de déplacement au sol, en m/s (celle de la plupart des héros).
pub const MOVE_SPEED: f32 = Mover::COMMON.run_forward;
/// Hauteur du sol.
pub const GROUND: f32 = 0.0;
/// Limite du tangage (regarder en haut ou en bas), en radians.
pub const MAX_PITCH: f32 = 1.5;

/// Rayon de la capsule de la plupart des héros, en mètres.
pub const RADIUS: f32 = Mover::COMMON.radius;
/// Hauteur de la capsule (pieds → sommet du crâne).
pub const HEIGHT: f32 = Mover::COMMON.height;
/// Vitesse verticale maximale d'une glissade (m/s).
pub const MAX_SLIDE: f32 = 20.0;
/// Bouton : saut (en vol : monter).
pub const JUMP: u16 = 1;
/// Bouton : descendre (en vol).
pub const DESCEND: u16 = 2;
/// Bouton : courir (héros qui savent le faire, voir [`heroes`]).
pub const SPRINT: u16 = 16;
/// Bouton : s'accroupir (tant qu'il est tenu).
pub const CROUCH: u16 = 64;
/// Vitesse au sol accroupi, en m/s : celle pour laquelle sont faites les
/// animations du jeu.
pub const CROUCH_SPEED: f32 = Mover::COMMON.crouch_forward;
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
    pub buttons: u16,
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
    pub const SIZE: usize = 20;

    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut bytes = [0; Self::SIZE];
        bytes[0..4].copy_from_slice(&self.sequence.to_le_bytes());
        bytes[4] = self.forward as u8;
        bytes[5] = self.right as u8;
        bytes[6..8].copy_from_slice(&self.buttons.to_le_bytes());
        bytes[8..12].copy_from_slice(&self.yaw.to_le_bytes());
        bytes[12..16].copy_from_slice(&self.pitch.to_le_bytes());
        bytes[16..20].copy_from_slice(&self.seen.to_le_bytes());
        bytes
    }

    /// Lit une commande ; `None` si les angles ne sont pas des nombres finis.
    pub fn from_bytes(bytes: &[u8; Self::SIZE]) -> Option<Self> {
        let f32_at = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().expect("4"));
        let command = Self {
            sequence: u32::from_le_bytes(bytes[0..4].try_into().expect("4")),
            forward: bytes[4] as i8,
            right: bytes[5] as i8,
            buttons: u16::from_le_bytes([bytes[6], bytes[7]]),
            yaw: f32_at(8),
            pitch: f32_at(12),
            seen: u32::from_le_bytes(bytes[16..20].try_into().expect("4")),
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
    pub fn height(&self, mover: &Mover) -> f32 {
        mover.body_height(self.crouch)
    }

    fn body(&self, mover: &Mover) -> Body {
        Body {
            radius: mover.radius,
            height: mover.body_height(self.crouch),
            lift: mover.body_lift(self.crouch),
        }
    }

    /// Avance d'un pas vers la position accroupie ou debout. Sous un plafond
    /// bas, on ne se relève pas.
    fn bend(
        &mut self,
        wanted: bool,
        dt: f32,
        world: Option<&collision::CollisionMesh>,
        mover: &Mover,
    ) {
        let part = dt / CROUCH_TIME;
        if wanted {
            self.crouch = (self.crouch + part).min(1.0);
        } else if self.crouch > 0.0 {
            let mut taller = *self;
            taller.crouch = (self.crouch - part).max(0.0);
            let height = self.height(mover);
            let rise = taller.height(mover) - height;
            let blocked =
                world.is_some_and(|world| headroom(world, self.position, height, rise).is_some());
            if !blocked {
                *self = taller;
            }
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

/// Corps d'un joueur, au-dessus de ses pieds.
#[derive(Clone, Copy, Debug)]
struct Body {
    radius: f32,
    /// Des pieds au sommet du crâne.
    height: f32,
    /// Des pieds au bas du corps : ce qui est plus bas passe dessous.
    lift: f32,
}

/// Avance la simulation d'un pas de `dt` secondes avec `command`.
pub fn step(state: &PlayerState, command: &Command, dt: f32) -> PlayerState {
    step_at(state, command, dt, None, &Mover::COMMON, 1.0)
}

/// Comme [`step`], dans la géométrie de collision `world` (sans géométrie :
/// [`step`], sol plat).
pub fn step_in(
    state: &PlayerState,
    command: &Command,
    dt: f32,
    world: Option<&collision::CollisionMesh>,
) -> PlayerState {
    step_at(state, command, dt, world, &Mover::COMMON, 1.0)
}

/// Comme [`step_in`], avec la fiche `mover` d'un héros, dont `boost` multiplie
/// les vitesses ([`heroes::Kit::boost`]).
pub fn step_at(
    state: &PlayerState,
    command: &Command,
    dt: f32,
    world: Option<&collision::CollisionMesh>,
    mover: &Mover,
    boost: f32,
) -> PlayerState {
    let mut next = *state;
    next.yaw = command.yaw;
    next.pitch = command.pitch.clamp(-MAX_PITCH, MAX_PITCH);
    next.bend(command.buttons & CROUCH != 0, dt, world, mover);

    // Un saut quitte le sol avant de compter : l'élan est déjà celui de l'air.
    if state.grounded && command.buttons & JUMP != 0 {
        next.velocity[1] = mover.jump;
        next.grounded = false;
    }
    let before = next.velocity;
    let crouched = next.crouch > 0.5;
    let hold = if next.grounded {
        Hold::Ground
    } else {
        Hold::Air
    };
    next.velocity = mover.velocity(before, command, (hold, crouched), boost, dt);
    if next.grounded {
        next.velocity[1] = 0.0;
    }

    let Some(world) = world else {
        for axis in 0..3 {
            next.position[axis] += next.velocity[axis] * dt;
        }
        if next.position[1] <= GROUND {
            next.position[1] = GROUND;
            next.velocity[1] = 0.0;
            next.grounded = true;
        }
        return next;
    };
    let body = next.body(mover);

    // Horizontal, par petits pas (pas plus d'un demi-rayon) pour ne pas
    // traverser un mur fin ; après chaque pas, la capsule est repoussée
    // hors des murs.
    let from = next.position;
    let mut go = walk(world, from, body, next.velocity, dt);
    if hold == Hold::Air && go.blocked {
        // Contre un mur, on se dirige bien moins : le pas est refait.
        next.velocity = mover.velocity(before, command, (Hold::Wall, crouched), boost, dt);
        go = walk(world, from, body, next.velocity, dt);
    }
    next.position = go.to;
    let moved = go.moved;
    // Ce qu'un mur a pris à l'élan est perdu.
    if go.blocked {
        next.velocity[0] = (go.to[0] - from[0]) / dt;
        next.velocity[2] = (go.to[2] - from[2]) / dt;
    }

    // Vertical.
    let [px, py, pz] = next.position;
    let fall = next.velocity[1] * dt;
    if next.velocity[1] > 0.0 {
        // Montée : plafond au-dessus de la tête ?
        match headroom(world, next.position, body.height, fall) {
            Some(room) => {
                next.position[1] = py + room;
                next.velocity[1] = 0.0;
            }
            None => next.position[1] = py + fall,
        }
        next.grounded = false;
        return next;
    }
    // Descente ou marche : un appui, du bas du corps jusqu'à la chute de ce
    // pas, ou jusqu'à la descente qu'on suit au sol.
    let down = if state.grounded {
        mover.step_down.max(moved * 1.1)
    } else {
        -fall
    };
    match support(world, next.position, body.lift, down, mover) {
        Support::Ground(top) => {
            // Une marche se monte ou se descend en quelques pas, vite mais
            // sans à-coup ; jamais moins vite qu'une pente à la même allure, ni
            // en laissant le sol approcher du corps.
            let gap = top - py;
            let least = (moved * 1.1 - fall).max(gap - body.lift * 0.5);
            let step = (gap.abs() * SETTLE).max(least);
            let mut rise = if gap.abs() - step < 0.01 {
                gap
            } else {
                step.copysign(gap)
            };
            if rise > 0.0
                && let Some(room) = headroom(world, [px, py, pz], body.height, rise)
            {
                rise = room;
            }
            next.position[1] = py + rise;
            next.velocity[1] = 0.0;
            next.grounded = true;
        }
        // Surface où l'on ne tient pas (règle « No Walk » ou pente trop
        // raide) : on glisse dessus au lieu de la traverser, sans jamais
        // la remonter.
        Support::Steep(hit) => {
            let surface = py + body.lift - hit.distance;
            slide(world, &mut next, hit, surface.min(py), dt, mover);
        }
        Support::None => {
            next.position[1] = py + fall;
            next.grounded = false;
        }
    }
    next
}

/// Déplacement horizontal d'un pas.
struct Walk {
    to: [f32; 3],
    /// Distance faite, à l'horizontale.
    moved: f32,
    /// Un mur en a pris une part.
    blocked: bool,
}

/// Avance de `from` à la vitesse horizontale de `velocity`, contre les murs.
fn walk(
    world: &collision::CollisionMesh,
    from: [f32; 3],
    body: Body,
    velocity: [f32; 3],
    dt: f32,
) -> Walk {
    let (dx, dz) = (velocity[0] * dt, velocity[2] * dt);
    let distance = dx.hypot(dz);
    let steps = ((distance / (body.radius * 0.5)).ceil() as u32).clamp(1, 16);
    let mut to = from;
    for _ in 0..steps {
        advance(world, &mut to, body, dx / steps as f32, dz / steps as f32);
    }
    let moved = (to[0] - from[0]).hypot(to[2] - from[2]);
    Walk {
        to,
        moved,
        blocked: moved < distance * 0.999,
    }
}

/// Part d'une marche franchie à chaque pas de simulation.
const SETTLE: f32 = 0.4;

/// Ce qu'il y a sous les pieds.
enum Support {
    /// Un appui, à cette hauteur.
    Ground(f32),
    /// Une surface où l'on ne tient pas, sous le centre.
    Steep(collision::RayHit),
    None,
}

/// Cherche un appui de `up` au-dessus des pieds à `down` en dessous : sous leur
/// centre, sinon sur le cercle d'appui. Un bord sous le cercle suffit donc à
/// porter le joueur, même s'il l'a manqué de peu.
fn support(
    world: &collision::CollisionMesh,
    [x, y, z]: [f32; 3],
    up: f32,
    down: f32,
    mover: &Mover,
) -> Support {
    let below = |x: f32, z: f32| world.raycast([x, y + up, z], [0.0, -1.0, 0.0], up + down);
    let steep = mover.walkable();
    let center = below(x, z);
    if let Some(hit) = &center
        && world.walkable(hit, steep)
    {
        return Support::Ground(y + up - hit.distance);
    }
    // Huit points du cercle : axes et diagonales.
    let diagonal = std::f32::consts::FRAC_1_SQRT_2;
    let ring = [
        [0.0, 1.0],
        [diagonal, diagonal],
        [1.0, 0.0],
        [diagonal, -diagonal],
        [0.0, -1.0],
        [-diagonal, -diagonal],
        [-1.0, 0.0],
        [-diagonal, diagonal],
    ];
    let tops = ring.into_iter().filter_map(|[dx, dz]| {
        let (dx, dz) = (dx * mover.footing, dz * mover.footing);
        let hit = below(x + dx, z + dz).filter(|hit| world.walkable(hit, steep))?;
        // Hauteur de ce sol au centre, sans dépasser le point trouvé.
        let [nx, ny, nz] = hit.normal;
        let slope = (nx * dx + nz * dz) / ny;
        Some(y + up - hit.distance + slope.min(0.0))
    });
    match (tops.reduce(f32::max), center) {
        // Une face raide qui dépasse cet appui le rend inutile.
        (top, Some(hit)) if top.is_none_or(|top| top < y + up - hit.distance) => {
            Support::Steep(hit)
        }
        (Some(top), _) => Support::Ground(top),
        (None, _) => Support::None,
    }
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
    mover: &Mover,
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
    let vy = (next.velocity[1].min(0.0) - mover.gravity() * tilt * dt).max(-MAX_SLIDE);
    let along = -vy * ny / tilt;
    let (dx, dz) = (along * nx * dt, along * nz * dt);
    let from = next.position;
    let body = next.body(mover);
    advance(world, &mut next.position, body, dx, dz);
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
    mover: &Mover,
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
    let body = next.body(mover);
    let steps = (distance / (body.radius * 0.25)).ceil().max(1.0);
    let part = distance / steps;
    // Dernier endroit où l'on tient : un bond ne finit pas sur une face raide.
    let mut held = next;
    let mut stuck = 0;
    for _ in 0..steps as u32 {
        let from = next.position;
        advance(world, &mut next.position, body, x * part, z * part);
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
        // Parti du sol, il s'y repose dès qu'il le retrouve.
        let down = if state.grounded { mover.step_down } else { 0.0 };
        match support(world, next.position, body.lift, down, mover) {
            Support::Ground(top) => {
                next.position[1] = top;
                next.grounded = true;
            }
            // Face trop raide : le bord d'une marche se franchit. Une vraie
            // pente finit par monter jusqu'au corps, et l'arrête.
            Support::Steep(hit) if hit.distance < body.lift => continue,
            _ => next.grounded = false,
        }
        held = next;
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
    mover: &Mover,
) -> (PlayerState, bool) {
    let mut next = *state;
    next.yaw = command.yaw;
    next.pitch = command.pitch.clamp(-MAX_PITCH, MAX_PITCH);
    next.bend(false, dt, Some(world), mover);
    let body = next.body(mover);
    let (x, z) = heading(command);
    let up = f32::from(u8::from(command.buttons & JUMP != 0))
        - f32::from(u8::from(command.buttons & DESCEND != 0));
    next.velocity = [x * FLY_SPEED, up * FLY_CLIMB, z * FLY_SPEED];
    next.grounded = false;

    let (dx, dz) = (next.velocity[0] * dt, next.velocity[2] * dt);
    let distance = (dx * dx + dz * dz).sqrt();
    let steps = ((distance / (body.radius * 0.5)).ceil() as u32).clamp(1, 16);
    for _ in 0..steps {
        advance(
            world,
            &mut next.position,
            body,
            dx / steps as f32,
            dz / steps as f32,
        );
    }

    let [px, py, pz] = next.position;
    let rise = next.velocity[1] * dt;
    let mut landed = false;
    if rise > 0.0 {
        next.position[1] = py + headroom(world, next.position, body.height, rise).unwrap_or(rise);
    } else if rise < 0.0 {
        // Sol sous les pieds : on se pose.
        // Cherché depuis la hauteur d'une marche : en avançant, les pieds ont
        // pu entrer un peu dans une pente.
        let from = [px, py + body.lift, pz];
        match world.raycast(from, [0.0, -1.0, 0.0], body.lift - rise) {
            Some(hit) if world.walkable(&hit, mover.walkable()) => {
                next.position[1] = py + body.lift - hit.distance;
                next.velocity[1] = 0.0;
                next.grounded = true;
                landed = true;
            }
            Some(hit) => next.position[1] = (py + body.lift - hit.distance).min(py),
            None => next.position[1] = py + rise,
        }
    }
    (next, landed)
}

/// Poussée d'un mur, au plus, à chaque petit pas d'un joueur arrêté (m).
const EJECT: f32 = 0.05;

/// Déplace le joueur à l'horizontale d'un petit pas, sans le laisser entrer
/// dans une surface : les murs repoussent la capsule, et ce qui passerait
/// quand même (rocher en pente, coin) arrête le pas ou le dévie le long de
/// l'obstacle.
fn advance(
    world: &collision::CollisionMesh,
    position: &mut [f32; 3],
    body: Body,
    dx: f32,
    dz: f32,
) {
    let from = *position;
    let moved = |dx: f32, dz: f32| {
        let mut to = [from[0] + dx, from[1], from[2] + dz];
        push_out_of_walls(world, &mut to, body);
        // Un mur dévie, il ne lance pas : dans un recoin plus étroit que le
        // corps, les poussées s'ajouteraient sans fin.
        let gone = [to[0] - from[0], to[2] - from[2]];
        let (length, most) = (gone[0].hypot(gone[1]), dx.hypot(dz).max(EJECT));
        if length > most {
            to[0] = from[0] + gone[0] * most / length;
            to[2] = from[2] + gone[1] * most / length;
        }
        to
    };
    let to = moved(dx, dz);
    let Some(normal) = obstacle(world, from, to, body) else {
        *position = to;
        return;
    };
    if inside(world, from, body).is_some() {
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
        if obstacle(world, from, to, body).is_none() {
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
    body: Body,
) -> Option<[f32; 3]> {
    let path = [0, 1, 2].map(|k| to[k] - from[k]);
    let length = (path[0] * path[0] + path[2] * path[2]).sqrt();
    let middle = [from[0], from[1] + (body.lift + body.height) * 0.5, from[2]];
    world
        .raycast(middle, path, length)
        .map(|hit| hit.normal)
        .or_else(|| inside(world, to, body))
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
fn inside(world: &collision::CollisionMesh, [x, y, z]: [f32; 3], body: Body) -> Option<[f32; 3]> {
    let top = [x, y + body.height - HEADROOM, z];
    let length = body.height - HEADROOM - body.lift;
    let hit = world.raycast(top, [0.0, -1.0, 0.0], length)?;
    Some(hit.normal)
}

/// Repousse horizontalement la capsule hors des triangles qu'elle touche,
/// au-dessus de la hauteur d'une marche (le bas est le domaine du sol et des
/// marches). Quelques passes, pour les coins.
fn push_out_of_walls(world: &collision::CollisionMesh, position: &mut [f32; 3], body: Body) {
    let Body {
        radius,
        height: size,
        lift,
    } = body;
    // Sphères le long de la capsule, de la hauteur de marche au sommet.
    let low = lift + radius;
    let high = (size - radius).max(low);
    let centers = [low, (low + high) * 0.5, high];
    for _ in 0..4 {
        let [x, y, z] = *position;
        let area = collision::Aabb {
            min: [x - radius, y + lift, z - radius],
            max: [x + radius, y + size, z + radius],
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
                if hd < 1e-6 || (hd * hd + dy * dy) >= radius * radius || dy.abs() > hd {
                    continue;
                }
                let depth = radius - (hd * hd + dy * dy).sqrt();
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
        // Un départ n'est pas tout à fait instantané.
        let gone = end.position[2];
        assert!((MOVE_SPEED - 0.15..MOVE_SPEED).contains(&gone), "{gone}");
        assert!(end.position[0].abs() < 1e-5);
        // Vers la droite à lacet 0 : −X.
        let right = step(&start, &command(0, 0, 127, 0.0), DT);
        assert!(right.position[0] < 0.0 && right.position[2].abs() < 1e-5);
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
        // v²/2g ≈ 1,03 m, moins la gravité du premier pas.
        assert!((0.95..1.05).contains(&peak), "sommet à {peak} m");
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

    /// Un saut qui manque un bord d'un rien y monte, même sans avancer ; trop
    /// bas, ou trop loin du bord, on retombe à côté.
    #[test]
    fn a_near_miss_climbs_the_ledge() {
        let (mut v, mut t) = (Vec::new(), Vec::new());
        boxed(&mut v, &mut t, [-20.0, -1.0, -20.0], [20.0, 0.0, 20.0]);
        boxed(&mut v, &mut t, [-20.0, 0.0, 2.0], [20.0, 2.0, 20.0]);
        let world = collision::CollisionMesh::new(v, t);
        let falls = |feet: f32, away: f32, forward: i8| {
            let mut state = PlayerState::at([0.0, feet, 2.0 - away]);
            state.grounded = false;
            let ahead = Command {
                forward,
                ..Command::default()
            };
            run(&world, state, ahead, 90).position[1]
        };
        for forward in [0, 127] {
            assert!((falls(1.6, 0.4, forward) - 2.0).abs() < 1e-3, "{forward}");
            assert!(falls(1.3, 0.4, forward) < 0.01, "{forward}");
        }
        assert!(falls(1.6, 0.55, 0) < 0.01);
        assert!((falls(1.7, 0.55, 127) - 2.0).abs() < 1e-3);
    }

    /// Au bord du vide, on tient tant que le cercle d'appui touche.
    #[test]
    fn feet_hold_on_an_edge_until_the_ring_leaves_it() {
        let (mut v, mut t) = (Vec::new(), Vec::new());
        boxed(&mut v, &mut t, [-20.0, -1.0, -20.0], [20.0, 0.0, 20.0]);
        boxed(&mut v, &mut t, [-20.0, 0.0, 2.0], [20.0, 2.0, 20.0]);
        let world = collision::CollisionMesh::new(v, t);
        let stands = |away: f32| {
            let mut state = PlayerState::at([0.0, 2.0, 2.0 - away]);
            state.grounded = true;
            run(&world, state, Command::default(), 60).position[1] > 1.99
        };
        assert!(stands(0.0) && stands(0.4) && !stands(0.5));
    }

    /// Un escalier se monte en douceur, sans ralentir ni quitter le sol.
    #[test]
    fn stairs_are_climbed_smoothly() {
        let (mut v, mut t) = (Vec::new(), Vec::new());
        boxed(&mut v, &mut t, [-20.0, -1.0, -20.0], [20.0, 0.0, 20.0]);
        for step in 0..20u8 {
            let (z, y) = (2.0 + f32::from(step) * 0.3, f32::from(step + 1) * 0.18);
            boxed(&mut v, &mut t, [-5.0, 0.0, z], [5.0, y, 30.0]);
        }
        let world = collision::CollisionMesh::new(v, t);
        let mut state = PlayerState::at([0.0; 3]);
        for _ in 0..90 {
            let next = step_in(&state, &command(0, 127, 0, 0.0), DT, Some(&world));
            let rise = next.position[1] - state.position[1];
            assert!(next.grounded && (0.0..0.13).contains(&rise), "{next:?}");
            state = next;
        }
        assert!(
            state.position[2] > 7.5 && state.position[1] > 3.0,
            "{state:?}"
        );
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
            state = step_fly(&state, &up, DT, &world, &Mover::COMMON).0;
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
            state = step_fly(&state, &forward, DT, &world, &Mover::COMMON).0;
        }
        assert!(state.position[2] <= 5.0 - RADIUS + 1e-3, "{state:?}");
        // Descente jusqu'au sol : posé.
        let down = Command {
            buttons: DESCEND,
            ..Command::default()
        };
        let mut landed = false;
        for _ in 0..200 {
            let (next, done) = step_fly(&state, &down, DT, &world, &Mover::COMMON);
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
        broken[8..12].copy_from_slice(&f32::NAN.to_le_bytes());
        assert_eq!(Command::from_bytes(&broken), None);
    }

    /// Dans un couloir plus étroit que le corps, on peut rester coincé, pas être
    /// lancé au loin.
    #[test]
    fn a_gap_too_narrow_never_throws_the_player() {
        let (mut v, mut t) = (Vec::new(), Vec::new());
        boxed(&mut v, &mut t, [-20.0, -1.0, -20.0], [20.0, 0.0, 20.0]);
        // Deux murs presque parallèles, qui se resserrent vers +z.
        for side in [-1.0f32, 1.0] {
            for part in 0..20u8 {
                let z = f32::from(part) * 0.5 - 5.0;
                let near = 0.45 - f32::from(part) * 0.01;
                let (a, b) = (side * near, side * (near + 1.0));
                boxed(&mut v, &mut t, [a.min(b), 0.0, z], [a.max(b), 3.0, z + 0.5]);
            }
        }
        let world = collision::CollisionMesh::new(v, t);
        for turn in 0..16u8 {
            let mut state = PlayerState::at([0.0; 3]);
            for index in 0..60 {
                let command = command(index, 127, 0, f32::from(turn) * 0.4);
                let next = step_in(&state, &command, DT, Some(&world));
                let gone = next.distance(&state);
                assert!(gone < 0.15, "{turn} {index} : {gone} m");
                state = next;
            }
        }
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
                state = step_at(&state, &command, DT, Some(&world), &Mover::COMMON, 1.5);
                let [x, y, z] = state.position;
                let ground = world.raycast([x, 20.0, z], [0.0, -1.0, 0.0], 40.0);
                let ground = 20.0 - ground.expect("sol").distance;
                // Au plus une hauteur de marche sous la surface.
                assert!(
                    y >= ground - Mover::COMMON.lift - 0.01,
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
                state = step_fly(&state, &up, DT, &world, &Mover::COMMON).0;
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
            assert_eq!((state.crouch, state.height(&Mover::COMMON)), (1.0, 1.25));
            let ahead = Command {
                forward: -127,
                ..Command::default()
            };
            let walk = |state: PlayerState, command: Command, steps: u32| {
                (0..steps).fold(state, |state, _| step_in(&state, &command, DT, world))
            };
            let slow = walk(state, crouching(-127), 10);
            assert!((slow.velocity[2] + CROUCH_SPEED).abs() < 1e-3);
            // Accroupi pendant un saut, l'élan de la course reste.
            let running = walk(PlayerState::at([0.0; 3]), ahead, 10);
            let mut hop = ahead;
            hop.buttons |= JUMP;
            let up = walk(walk(running, hop, 1), crouching(-127), 15);
            assert!(!up.grounded && up.velocity[2] < -4.8, "{up:?}");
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
            stuck.crouch > 0.5 && stuck.distance(&under) < 0.2,
            "{stuck:?}"
        );
        // Bouton lâché : toujours accroupi, il ressort et se relève.
        let out = walk(stuck, upright, 200);
        assert!(out.position[2] > 8.0 && out.crouch == 0.0, "{out:?}");
    }

    /// Un mur qu'on pousse en l'air prend l'essentiel du contrôle ; dès qu'on ne
    /// le pousse plus, tout revient.
    #[test]
    fn a_wall_weakens_control_in_the_air() {
        let world = arena();
        let mover = &Mover::COMMON;
        let along = |pushing| {
            let mut state = PlayerState::at([0.0, 1.5, 4.5]);
            state.grounded = false;
            // Vers +X, et vers le mur (+Z) si `pushing`.
            let yaw = std::f32::consts::FRAC_PI_4 * if pushing { 1.0 } else { 2.0 };
            let command = Command {
                forward: 127,
                yaw,
                ..Command::default()
            };
            for _ in 0..5 {
                state = step_at(&state, &command, DT, Some(&world), mover, 1.0);
            }
            state.velocity[0]
        };
        let (free, pushed) = (along(false), along(true));
        assert!(free > 1.4, "{free}");
        assert!((0.05..0.4).contains(&pushed), "{pushed}");
    }
}
