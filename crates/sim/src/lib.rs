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
//! Le sol est pour l'instant un plan à `y = 0` : pas encore de collisions
//! avec la géométrie des maps (voir [`collision`] : les requêtes existent,
//! le mouvement ne les utilise pas encore).

pub mod collision;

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

/// Bouton : saut.
pub const JUMP: u8 = 1;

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
}

impl Command {
    /// Taille d'une commande dans le format binaire.
    pub const SIZE: usize = 15;

    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut bytes = [0; Self::SIZE];
        bytes[0..4].copy_from_slice(&self.sequence.to_le_bytes());
        bytes[4] = self.forward as u8;
        bytes[5] = self.right as u8;
        bytes[6] = self.buttons;
        bytes[7..11].copy_from_slice(&self.yaw.to_le_bytes());
        bytes[11..15].copy_from_slice(&self.pitch.to_le_bytes());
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
    next.velocity[0] = x * MOVE_SPEED;
    next.velocity[2] = z * MOVE_SPEED;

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

/// Rejoue `commands` (dans l'ordre) depuis `state`.
pub fn replay(state: &PlayerState, commands: &[Command], dt: f32) -> PlayerState {
    commands
        .iter()
        .fold(*state, |state, command| step(&state, command, dt))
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
            })
            .collect();
        let start = PlayerState::at([1.0, 0.0, -2.0]);
        assert_eq!(replay(&start, &commands, DT), replay(&start, &commands, DT));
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
        };
        assert_eq!(Command::from_bytes(&original.to_bytes()), Some(original));
        let mut broken = original.to_bytes();
        broken[7..11].copy_from_slice(&f32::NAN.to_le_bytes());
        assert_eq!(Command::from_bytes(&broken), None);
    }
}
