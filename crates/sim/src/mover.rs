// SPDX-License-Identifier: MIT
//! Fiche de déplacement d'un héros, et la loi de vitesse qui l'utilise.
//!
//! Le corps est une capsule portée au-dessus des pieds ([`Mover::lift`]) : ce
//! qui est plus bas passe dessous, et se monte. Les pieds cherchent un appui
//! sous leur centre, puis sur un cercle ([`Mover::footing`]).
//!
//! Le sens des réglages et la loi de vitesse suivent ORPHEUS (MIT).

use crate::Command;

/// Gravité du monde, en m/s², que multiplie [`Mover::gravity`].
pub const WORLD_GRAVITY: f32 = 10.0;

macro_rules! mover {
    ($($(#[$doc:meta])* $field:ident = $common:literal, $low:literal, $high:literal;)*) => {
        /// Fiche de déplacement. Mètres et secondes, sauf mention.
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct Mover {
            $($(#[$doc])* pub $field: f32,)*
        }

        impl Mover {
            /// Valeurs de la plupart des héros.
            pub const COMMON: Self = Self { $($field: $common,)* };
            /// Chaque réglage, avec ses bornes.
            pub const FIELDS: &'static [(&'static str, f32, f32)] =
                &[$((stringify!($field), $low, $high),)*];

            /// Réglage du nom donné dans [`Self::FIELDS`].
            pub fn field(&mut self, name: &str) -> Option<&mut f32> {
                match name {
                    $(stringify!($field) => Some(&mut self.$field),)*
                    _ => None,
                }
            }
        }
    };
}

mover! {
    /// Des pieds au sommet du crâne.
    height = 2.0, 0.5, 6.0;
    radius = 0.5, 0.1, 2.0;
    /// Des pieds au bas du corps : hauteur de marche.
    lift = 0.5, 0.05, 2.0;
    /// Des pieds aux yeux, debout : départ des tirs et de la vue.
    eyes = 1.55, 0.2, 5.0;
    crouch_height = 1.25, 0.5, 6.0;
    crouch_lift = 0.25, 0.05, 2.0;
    crouch_eyes = 1.085, 0.2, 5.0;
    /// Rayon du cercle d'appui.
    footing = 0.45, 0.05, 2.0;
    /// Pente la plus raide où l'on tient, en degrés.
    slope = 45.0, 5.0, 85.0;
    /// Descente suivie sans quitter le sol.
    step_down = 0.5, 0.0, 2.0;
    run_forward = 5.5, 0.5, 20.0;
    run_backward = 4.95, 0.5, 20.0;
    run_strafe = 5.5, 0.5, 20.0;
    crouch_forward = 3.0, 0.5, 20.0;
    crouch_backward = 3.0, 0.5, 20.0;
    crouch_strafe = 3.0, 0.5, 20.0;
    /// Accélérations, en vitesses de course par seconde.
    accel_ground = 35.0, 0.1, 200.0;
    accel_air = 3.5, 0.0, 200.0;
    /// En l'air, contre un mur qu'on pousse.
    accel_wall = 0.5, 0.0, 200.0;
    /// Freinage au sol : base, puis part en plus par m/s au-delà d'une vitesse,
    /// en vitesses de course par seconde.
    brake_ground = 15.0, 0.0, 200.0;
    brake_ground_from = 6.2, 0.0, 100.0;
    brake_ground_more = 2.0, 0.0, 100.0;
    /// Pareil en l'air.
    brake_air = 0.0, 0.0, 200.0;
    brake_air_from = 5.5, 0.0, 100.0;
    brake_air_more = 0.35, 0.0, 100.0;
    /// Vitesse verticale d'un saut.
    jump = 6.0, 0.0, 40.0;
    /// Part de [`WORLD_GRAVITY`].
    gravity = 1.75, 0.1, 10.0;
    /// Vitesse de chute la plus haute.
    terminal = 30.0, 1.0, 200.0;
}

/// Ce qui tient le joueur.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hold {
    Ground,
    Air,
    /// En l'air, arrêté par un mur.
    Wall,
}

impl Mover {
    pub fn gravity(&self) -> f32 {
        WORLD_GRAVITY * self.gravity
    }

    /// Hauteur du corps ; `crouch` : de 0, debout, à 1, accroupi.
    pub fn body_height(&self, crouch: f32) -> f32 {
        self.height + (self.crouch_height - self.height) * crouch
    }

    /// Hauteur des yeux au-dessus des pieds.
    pub fn eye_height(&self, crouch: f32) -> f32 {
        self.eyes + (self.crouch_eyes - self.eyes) * crouch
    }

    /// Hauteur sous le corps.
    pub fn body_lift(&self, crouch: f32) -> f32 {
        self.lift + (self.crouch_lift - self.lift) * crouch
    }

    /// Composante verticale de la normale d'un sol où l'on tient.
    pub fn walkable(&self) -> f32 {
        // Un cheveu de moins : une pente de 45° pile se tient.
        self.slope.to_radians().cos() - 1e-3
    }

    /// Vitesses permises : devant, derrière, de côté.
    fn speeds(&self, crouched: bool, boost: f32) -> [f32; 3] {
        let speeds = if crouched {
            [
                self.crouch_forward,
                self.crouch_backward,
                self.crouch_strafe,
            ]
        } else {
            [self.run_forward, self.run_backward, self.run_strafe]
        };
        speeds.map(|speed| speed * boost)
    }

    /// Vitesse un pas plus tard, avant les collisions : freinage, puis
    /// accélération vers ce que demande `command`, puis gravité. En l'air,
    /// l'élan reste et se dirige peu. `boost` multiplie les vitesses (course).
    pub fn velocity(
        &self,
        [x, mut y, z]: [f32; 3],
        command: &Command,
        (hold, crouched): (Hold, bool),
        boost: f32,
        dt: f32,
    ) -> [f32; 3] {
        let grounded = hold == Hold::Ground;
        let (sin, cos) = command.yaw.sin_cos();
        let speeds = self.speeds(crouched, boost);
        let before = x.hypot(z);

        let (base, from, more) = if grounded {
            (
                self.brake_ground,
                self.brake_ground_from * boost,
                self.brake_ground_more,
            )
        } else {
            (
                self.brake_air,
                self.brake_air_from * boost,
                self.brake_air_more,
            )
        };
        let rate = (base + (before - from).max(0.0) * more) * self.run_forward;
        let kept = if before > 1e-6 {
            1.0 - (rate * dt / before).min(1.0)
        } else {
            0.0
        };
        let [x, z] = [x * kept, z * kept];

        let axis = |value: i8| (f32::from(value) / 127.0).max(-1.0);
        let (ahead, side) = (axis(command.forward), axis(command.right));
        let ahead = ahead * speeds[usize::from(ahead < 0.0)];
        let side = side * speeds[2];
        let wish = [sin * ahead - cos * side, cos * ahead + sin * side];
        let accel = match hold {
            Hold::Ground => self.accel_ground,
            Hold::Air => self.accel_air,
            Hold::Wall => self.accel_wall,
        };
        let step = accel * self.run_forward * boost * dt;
        // Vitesse permise dans une direction : entre celle de côté et celle de
        // face, ou de dos.
        let cap = |x: f32, z: f32| {
            let part = (sin * x + cos * z) / x.hypot(z).max(1e-6);
            speeds[2] + part.abs() * (speeds[usize::from(part < 0.0)] - speeds[2])
        };
        let [x, z] = steer([x, z], wish, step, cap);
        let speed = x.hypot(z);
        let allowed = speed.min(cap(x, z).max(before));
        let part = if speed > 1e-6 { allowed / speed } else { 0.0 };

        if !grounded {
            let gravity = self.gravity();
            if y < 0.0 {
                let drag = gravity * y * y / (self.terminal * self.terminal);
                y += (drag * dt).min(-y);
            }
            y -= gravity * dt;
        }
        [x * part, y, z * part]
    }
}

/// Rapproche une vitesse de celle voulue, de `step` au plus. Plus rapide que
/// voulu, on tourne sans ralentir.
fn steer(
    [x, z]: [f32; 2],
    [wx, wz]: [f32; 2],
    step: f32,
    cap: impl Fn(f32, f32) -> f32,
) -> [f32; 2] {
    let wish = wx.hypot(wz);
    if wish < 1e-6 {
        return [x, z];
    }
    let (wx, wz) = (wx / wish, wz / wish);
    let speed = x.hypot(z);
    let target = speed.max(wish.min(cap(wx, wz)));
    let (dx, dz) = (target * wx - x, target * wz - z);
    let delta = dx.hypot(dz);
    if delta < 1e-6 {
        return [x, z];
    }
    let part = (step / delta).min(1.0);
    let (x, z) = (x + part * dx, z + part * dz);
    let turned = x.hypot(z);
    if speed > 1e-6 && x * wx + z * wz > 0.0 && turned > 1e-6 {
        let wanted = speed + step.min(target - speed);
        return [x / turned * wanted, z / turned * wanted];
    }
    [x, z]
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 0.016;

    fn after(
        mover: &Mover,
        start: [f32; 3],
        command: &Command,
        hold: Hold,
        steps: u32,
    ) -> [f32; 3] {
        (0..steps).fold(start, |v, _| {
            mover.velocity(v, command, (hold, false), 1.0, DT)
        })
    }

    fn keys(forward: i8, right: i8) -> Command {
        Command {
            forward,
            right,
            ..Command::default()
        }
    }

    #[test]
    fn the_ground_answers_at_once_and_each_way_has_its_speed() {
        let mover = Mover::COMMON;
        let speed = |forward, right| {
            let [x, _, z] = after(&mover, [0.0; 3], &keys(forward, right), Hold::Ground, 6);
            x.hypot(z)
        };
        assert!((speed(127, 0) - 5.5).abs() < 1e-3);
        assert!((speed(-127, 0) - 4.95).abs() < 1e-3);
        assert!((speed(0, 127) - 5.5).abs() < 1e-3);
        assert!((speed(127, 127) - 5.5).abs() < 1e-3);
        // De côté et en reculant : entre les deux.
        assert!((4.95..5.5).contains(&speed(-127, 127)));
        // Touches lâchées : arrêté en un dixième de seconde.
        let still = after(&mover, [0.0, 0.0, 5.5], &keys(0, 0), Hold::Ground, 6);
        assert_eq!(still, [0.0; 3]);
    }

    #[test]
    fn the_air_keeps_its_momentum() {
        let mover = Mover::COMMON;
        let [_, _, z] = after(&mover, [0.0, 0.0, 5.5], &keys(0, 0), Hold::Air, 30);
        assert_eq!(z, 5.5);
        // À contresens, il faut plus d'un quart de seconde pour s'arrêter.
        let back = |steps| after(&mover, [0.0, 0.0, 5.5], &keys(-127, 0), Hold::Air, steps)[2];
        assert!(
            back(10) > 1.0 && back(40) < -4.0,
            "{} {}",
            back(10),
            back(40)
        );
        // La chute s'arrête d'accélérer.
        let [_, y, _] = after(&mover, [0.0; 3], &keys(0, 0), Hold::Air, 600);
        assert!((y + mover.terminal).abs() < 0.5, "{y}");
    }

    #[test]
    fn every_field_has_a_name_and_a_valid_common_value() {
        let mut mover = Mover::COMMON;
        for (name, low, high) in Mover::FIELDS {
            let value = *mover.field(name).unwrap();
            assert!((*low..=*high).contains(&value), "{name}");
        }
        assert!(mover.field("inconnu").is_none());
    }
}
