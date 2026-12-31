// SPDX-License-Identifier: MIT
//! Capacités à charges et à temps de recharge.
//!
//! Une capacité est un jeu de valeurs ([`Ability`]) et une brique ([`Effect`])
//! qui dit ce qu'elle fait. Ce que le joueur en a consommé ([`Abilities`]) est
//! une simple valeur copiable, comme le reste de son état : repartir d'un
//! ancien état et rejouer les mêmes commandes redonne exactement la suite. Le
//! temps ne se compte qu'en pas de simulation.

use std::borrow::Cow;

use crate::collision::CollisionMesh;
use crate::combat::{FIRE, Fired, RELOAD, ROCKETS, WeaponState};
use crate::heroes::{Kit, UltimateEffect, Visor};
use crate::{Command, MAX_PITCH, PlayerState, SPRINT, dash, step_at};

/// Bouton de la première capacité (Maj) : le même que la course.
pub const ABILITY_1: u16 = SPRINT;
/// Bouton de la seconde capacité (E).
pub const ABILITY_2: u16 = 128;
/// Bouton de la capacité ultime (A).
pub const ULTIMATE: u16 = 256;

/// Points de charge ultime gagnés chaque seconde sans rien faire ; un point de
/// dégât infligé en vaut un.
pub const PASSIVE_CHARGE: f32 = 5.0;

/// Capacités d'un héros, au plus.
pub const SLOTS: usize = 2;
/// Positions gardées pour le retour en arrière.
const POINTS: usize = 32;

/// Champ de soins : il reste où il est posé, et soigne ceux qui s'y tiennent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Field {
    /// En mètres.
    pub radius: f32,
    /// En secondes.
    pub duration: f32,
    /// Points de vie rendus chaque seconde.
    pub heal: f32,
}

/// Ce que fait une capacité.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Effect {
    /// Bond instantané de `distance` mètres à l'horizontale, dans la direction
    /// du déplacement (sans déplacement : devant soi). Les murs l'arrêtent.
    Dash { distance: f32 },
    /// Retour là où l'on était il y a `window` secondes, en `duration`
    /// secondes, par le même chemin. L'arme en ressort pleine, et les points
    /// de vie comme ils étaient, si c'était mieux.
    Rewind { window: f32, duration: f32 },
    /// Posé à ses pieds par celui qui juge ([`crate::arena`]).
    Field(Field),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ability {
    pub name: Cow<'static, str>,
    /// [`ABILITY_1`] ou [`ABILITY_2`].
    pub button: u16,
    pub charges: u8,
    /// Secondes pour regagner une charge ; elles reviennent une par une.
    pub cooldown: f32,
    pub effect: Effect,
}

/// Charges d'une capacité.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Slot {
    pub charges: u8,
    /// Secondes avant la charge suivante ; 0 : toutes là.
    pub recharge: f32,
}

/// Où en sont les capacités : ce que le serveur envoie.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AbilityState {
    pub slots: [Slot; SLOTS],
    /// Boutons déjà enfoncés : une capacité part à l'appui, pas tant qu'on
    /// tient la touche.
    pub held: u16,
    /// Points de charge ultime.
    pub charge: f32,
    /// Secondes restantes d'un retour en arrière ; 0 : aucun.
    pub rewind: f32,
    /// Et d'une visée automatique.
    pub visor: f32,
    /// Points de vie perdus : seul celui qui juge les compte.
    pub hurt: f32,
}

impl AbilityState {
    /// Même état, aux arrondis près. Les points de vie n'en sont pas : le
    /// joueur ne les prédit pas.
    pub fn agrees(&self, other: &Self) -> bool {
        let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
        self.held == other.held
            && near(self.rewind, other.rewind)
            && near(self.visor, other.visor)
            && (self.charge - other.charge).abs() < 0.1
            && self
                .slots
                .iter()
                .zip(&other.slots)
                .all(|(a, b)| a.charges == b.charges && near(a.recharge, b.recharge))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Point {
    position: [f32; 3],
    crouch: f32,
    grounded: bool,
    hurt: f32,
}

impl Point {
    fn of(state: &PlayerState, hurt: f32) -> Self {
        Self {
            position: state.position,
            crouch: state.crouch,
            grounded: state.grounded,
            hurt,
        }
    }
}

/// Chemin des dernières secondes, du plus récent au plus ancien.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Trail {
    points: [Point; POINTS],
    len: usize,
    /// Secondes depuis le dernier point.
    since: f32,
}

impl Trail {
    fn push(&mut self, state: &PlayerState, hurt: f32) {
        self.points.rotate_right(1);
        self.points[0] = Point::of(state, hurt);
        self.len = (self.len + 1).min(POINTS);
    }

    fn record(&mut self, state: &PlayerState, hurt: f32, window: f32, dt: f32) {
        self.since += dt;
        let every = window / (POINTS - 1) as f32;
        if self.len == 0 || self.since >= every {
            self.since = if self.len == 0 {
                0.0
            } else {
                (self.since - every).min(every)
            };
            self.push(state, hurt);
        }
    }

    /// Point du chemin, de 0 (départ du retour) à 1 (le plus ancien).
    fn at(&self, part: f32) -> Point {
        let last = self.len.saturating_sub(1);
        let along = part.clamp(0.0, 1.0) * last as f32;
        let index = (along as usize).min(last);
        let (from, to) = (self.points[index], self.points[(index + 1).min(last)]);
        let mix = along - index as f32;
        let blend = |a: f32, b: f32| a + (b - a) * mix;
        Point {
            position: std::array::from_fn(|i| blend(from.position[i], to.position[i])),
            crouch: blend(from.crouch, to.crouch),
            grounded: from.grounded && to.grounded,
            hurt: blend(from.hurt, to.hurt),
        }
    }
}

/// Capacités d'un joueur : leur état, et le chemin qu'il a suivi.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Abilities {
    pub state: AbilityState,
    trail: Trail,
}

impl Abilities {
    /// Toutes les charges.
    pub fn full(kit: &Kit) -> Self {
        let mut abilities = Self::default();
        for (slot, ability) in abilities.state.slots.iter_mut().zip(&kit.abilities) {
            slot.charges = ability.as_ref().map_or(0, |ability| ability.charges);
        }
        abilities
    }

    /// Points de vie restants ; 0 : à terre.
    pub fn health(&self, kit: &Kit) -> f32 {
        (kit.health - self.state.hurt).clamp(0.0, kit.health)
    }

    pub fn alive(&self, kit: &Kit) -> bool {
        self.state.hurt < kit.health
    }

    /// Un retour en arrière est en cours : ni déplacement, ni tir.
    pub fn rewinding(&self) -> bool {
        self.state.rewind > 0.0
    }

    /// Visée automatique en cours, s'il y en a une.
    pub fn visor(&self, kit: &Kit) -> Option<Visor> {
        let ultimate = kit.ultimate.as_ref().filter(|_| self.state.visor > 0.0)?;
        ultimate.effect.visor()
    }

    fn recharge(&mut self, kit: &Kit, dt: f32) {
        for (slot, ability) in self.state.slots.iter_mut().zip(&kit.abilities) {
            let Some(ability) = ability.as_ref().filter(|a| slot.charges < a.charges) else {
                slot.recharge = 0.0;
                continue;
            };
            slot.recharge -= dt;
            if slot.recharge <= 0.0 {
                slot.charges += 1;
                slot.recharge = if slot.charges < ability.charges {
                    slot.recharge + ability.cooldown
                } else {
                    0.0
                };
            }
        }
    }

    /// Capacité déclenchée par `buttons` : sa charge est consommée.
    fn used(&mut self, kit: &Kit, buttons: u16) -> Option<(u16, Effect)> {
        let pressed = buttons & !self.state.held;
        self.state.held = buttons & (ABILITY_1 | ABILITY_2 | ULTIMATE);
        if self.rewinding() {
            return None;
        }
        let slots = self.state.slots.iter_mut().zip(&kit.abilities);
        for (slot, ability) in slots {
            let Some(ability) = ability else { continue };
            if pressed & ability.button == 0 || slot.charges == 0 {
                continue;
            }
            if slot.charges == ability.charges {
                slot.recharge = ability.cooldown;
            }
            slot.charges -= 1;
            return Some((ability.button, ability.effect));
        }
        None
    }

    /// Charge gagnée en infligeant `damage` : seul celui qui juge le sait.
    /// Rien ne se gagne pendant qu'elle sert.
    pub fn earn(&mut self, kit: &Kit, damage: f32) {
        if self.state.visor > 0.0 {
            return;
        }
        let cost = kit.ultimate.as_ref().map_or(0.0, |ultimate| ultimate.cost);
        self.state.charge = (self.state.charge + damage).min(cost);
    }

    /// L'ultime part, si elle est chargée : `held` sont les boutons d'avant.
    fn unleashed(&mut self, kit: &Kit, buttons: u16, held: u16) -> bool {
        let ready = kit
            .ultimate
            .as_ref()
            .is_some_and(|ultimate| self.state.charge >= ultimate.cost);
        let asked = buttons & !held & ULTIMATE != 0;
        let gone = ready && asked && !self.rewinding();
        if gone {
            let effect = kit.ultimate.as_ref().map(|ultimate| ultimate.effect);
            if let Some(visor) = effect.and_then(UltimateEffect::visor) {
                self.state.visor = visor.duration;
            }
            self.state.charge = 0.0;
        }
        gone
    }

    fn rewind(&self, kit: &Kit) -> Option<(f32, f32)> {
        kit.abilities.iter().flatten().find_map(|a| match a.effect {
            Effect::Rewind { window, duration } => Some((window, duration)),
            Effect::Dash { .. } | Effect::Field(_) => None,
        })
    }
}

/// Avance d'un pas un joueur et tout ce qu'il porte : capacités, mouvement,
/// arme. C'est la même fonction pour la prédiction du client, son rejeu et le
/// serveur.
pub fn step_hero(
    state: &PlayerState,
    (weapon, abilities): (&mut WeaponState, &mut Abilities),
    kit: &Kit,
    command: &Command,
    dt: f32,
    world: Option<&CollisionMesh>,
) -> (PlayerState, Fired) {
    if !abilities.alive(kit) {
        // À terre : il ne fait que tomber et regarder autour de lui.
        let still = Command {
            sequence: command.sequence,
            yaw: command.yaw,
            pitch: command.pitch,
            ..Command::default()
        };
        abilities.state.held = command.buttons & (ABILITY_1 | ABILITY_2 | ULTIMATE);
        let next = step_at(state, &still, dt, world, &kit.mover, 1.0);
        return (next, Fired::default());
    }
    abilities.recharge(kit, dt);
    abilities.state.visor = (abilities.state.visor - dt).max(0.0);
    abilities.earn(kit, PASSIVE_CHARGE * dt);
    let held = abilities.state.held;
    let used = abilities.used(kit, command.buttons);
    let ultimate = abilities.unleashed(kit, command.buttons, held);
    let mut start = *state;
    match used {
        Some((_, Effect::Dash { distance })) => {
            start = dash(state, command, distance, world, &kit.mover)
        }
        Some((_, Effect::Rewind { duration, .. })) => {
            abilities.trail.push(state, abilities.state.hurt);
            abilities.state.rewind = duration.max(dt);
        }
        Some((_, Effect::Field(_))) | None => {}
    }
    let rewind = abilities.rewind(kit);
    let (next, mut fired) = match rewind.filter(|_| abilities.rewinding()) {
        Some((_, duration)) => {
            let left = abilities.state.rewind - dt;
            // Le dernier pas ne laisse pas un reste d'arrondi.
            let done = left < dt * 0.01;
            abilities.state.rewind = if done { 0.0 } else { left };
            let part = 1.0 - abilities.state.rewind / duration.max(dt);
            let point = abilities.trail.at(part);
            let next = PlayerState {
                position: point.position,
                velocity: [0.0; 3],
                yaw: command.yaw,
                pitch: command.pitch.clamp(-MAX_PITCH, MAX_PITCH),
                grounded: point.grounded,
                crouch: point.crouch,
            };
            let hands_off = command.buttons & !(FIRE | RELOAD | ROCKETS);
            weapon.step(kit, hands_off, dt, None);
            if done {
                abilities.state.hurt = abilities.state.hurt.min(point.hurt);
                *weapon = WeaponState {
                    rockets: weapon.rockets,
                    ..WeaponState::full(&kit.weapon)
                };
                abilities.trail = Trail::default();
            }
            (next, Fired::default())
        }
        None => {
            abilities.state.rewind = 0.0;
            let next = step_at(&start, command, dt, world, &kit.mover, kit.boost(command));
            let reload = abilities.visor(kit).map(|visor| visor.reload);
            (next, weapon.step(kit, command.buttons, dt, reload))
        }
    };
    if let Some((window, _)) = rewind.filter(|_| !abilities.rewinding()) {
        let hurt = abilities.state.hurt;
        abilities.trail.record(&next, hurt, window, dt);
    }
    fired.ability = used.map_or(0, |(button, _)| button);
    fired.ultimate = ultimate;
    (next, fired)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heroes::TRACER;
    use crate::{CROUCH, JUMP, RADIUS};

    const DT: f32 = 0.016;

    struct Player {
        state: PlayerState,
        weapon: WeaponState,
        abilities: Abilities,
    }

    impl Player {
        fn new() -> Self {
            Self {
                state: PlayerState::at([0.0; 3]),
                weapon: WeaponState::full(&TRACER.weapon),
                abilities: Abilities::full(&TRACER),
            }
        }

        fn step(&mut self, command: &Command, world: Option<&CollisionMesh>) -> Fired {
            let gear = (&mut self.weapon, &mut self.abilities);
            let (next, fired) = step_hero(&self.state, gear, &TRACER, command, DT, world);
            self.state = next;
            fired
        }
    }

    fn press(buttons: u16) -> Command {
        Command {
            buttons,
            ..Command::default()
        }
    }

    fn blink() -> f32 {
        match TRACER.abilities[0].as_ref().unwrap().effect {
            Effect::Dash { distance } => distance,
            other => panic!("{other:?}"),
        }
    }

    fn recall() -> (f32, f32) {
        match TRACER.abilities[1].as_ref().unwrap().effect {
            Effect::Rewind { window, duration } => (window, duration),
            other => panic!("{other:?}"),
        }
    }

    /// Sol de `half` mètres de demi-côté, avec d'autres rectangles.
    fn world(half: f32, walls: &[[[f32; 3]; 4]]) -> CollisionMesh {
        let floor = [
            [-half, 0.0, -half],
            [-half, 0.0, half],
            [half, 0.0, half],
            [half, 0.0, -half],
        ];
        let (mut points, mut triangles) = (Vec::new(), Vec::new());
        for face in std::iter::once(&floor).chain(walls) {
            let first = points.len() as u32;
            points.extend(face);
            triangles.extend([[first, first + 1, first + 2], [first, first + 2, first + 3]]);
        }
        CollisionMesh::new(points, triangles)
    }

    fn wall(z: f32) -> [[f32; 3]; 4] {
        [
            [-20.0, 0.0, z],
            [20.0, 0.0, z],
            [20.0, 5.0, z],
            [-20.0, 5.0, z],
        ]
    }

    /// À terre, plus rien ne part ni n'avance ; le retour rend la vie d'avant.
    #[test]
    fn health_stops_the_player_and_comes_back_with_a_rewind() {
        let mut player = Player::new();
        for _ in 0..200 {
            player.step(&press(0), None);
        }
        player.abilities.state.hurt = 100.0;
        assert_eq!(player.step(&press(ABILITY_2), None).ability, ABILITY_2);
        while player.abilities.rewinding() {
            player.step(&press(0), None);
        }
        assert_eq!(player.abilities.state.hurt, 0.0);
        player.abilities.state.hurt = TRACER.health;
        let before = player.state;
        let command = Command {
            forward: 127,
            ..press(FIRE | JUMP | ABILITY_1)
        };
        assert_eq!(player.step(&command, None), Fired::default());
        assert_eq!(player.state.position, before.position);
    }

    /// La visière vide la charge, dure ce qu'elle dit, ne se recharge pas
    /// pendant ce temps et raccourcit le rechargement.
    #[test]
    fn a_visor_lasts_and_reloads_faster() {
        let kit = &crate::heroes::SOLDIER_76;
        let ultimate = kit.ultimate.as_ref().unwrap();
        let visor = ultimate.effect.visor().unwrap();
        let mut weapon = WeaponState::full(&kit.weapon);
        let mut abilities = Abilities::full(kit);
        abilities.earn(kit, ultimate.cost);
        weapon.ammo = 1;
        let state = PlayerState::at([0.0; 3]);
        let step = |weapon: &mut WeaponState, abilities: &mut Abilities, buttons| {
            step_hero(&state, (weapon, abilities), kit, &press(buttons), DT, None).1
        };
        assert!(step(&mut weapon, &mut abilities, ULTIMATE | RELOAD).ultimate);
        assert_eq!(weapon.reload, visor.reload);
        abilities.earn(kit, 100.0);
        assert_eq!(abilities.state.charge, 0.0);
        let mut steps = 0;
        while abilities.visor(kit).is_some() {
            step(&mut weapon, &mut abilities, 0);
            steps += 1;
        }
        assert!((steps as f32 * DT - visor.duration).abs() <= 2.0 * DT);
        assert_eq!(weapon.ammo, kit.weapon.magazine);
    }

    #[test]
    fn a_dash_follows_the_movement_or_the_look() {
        let mut still = Player::new();
        assert_eq!(still.step(&press(ABILITY_1), None).ability, ABILITY_1);
        assert!((still.state.position[2] - blink()).abs() < 1e-3);
        let mut left = Player::new();
        let command = Command {
            right: -127,
            // Regarder en l'air n'y change rien.
            pitch: 1.0,
            ..press(ABILITY_1)
        };
        left.step(&command, None);
        let step = TRACER.mover.run_forward * DT;
        let [x, y, z] = left.state.position;
        assert!((0.0..=step).contains(&(x - blink())) && y == 0.0 && z.abs() < 1e-3);
    }

    /// Une charge par appui, puis elles reviennent une par une.
    #[test]
    fn charges_are_spent_one_per_press_and_come_back_one_by_one() {
        let kit = TRACER.abilities[0].as_ref().unwrap();
        let mut player = Player::new();
        let held: u32 = (0..20)
            .map(|_| u32::from(player.step(&press(ABILITY_1), None).ability != 0))
            .sum();
        assert_eq!(held, 1, "touche tenue");
        for _ in 0..kit.charges {
            player.step(&press(0), None);
            player.step(&press(ABILITY_1), None);
        }
        assert_eq!(player.abilities.state.slots[0].charges, 0);
        player.step(&press(0), None);
        assert_eq!(player.step(&press(ABILITY_1), None).ability, 0);
        let mut back = Vec::new();
        for step in 0..1000 {
            let before = player.abilities.state.slots[0].charges;
            player.step(&press(0), None);
            if player.abilities.state.slots[0].charges > before {
                back.push(step as f32 * DT);
            }
        }
        assert_eq!(back.len(), usize::from(kit.charges));
        for pair in back.windows(2) {
            assert!((pair[1] - pair[0] - kit.cooldown).abs() < 0.04, "{back:?}");
        }
        assert_eq!(player.abilities.state.slots[0].recharge, 0.0);
    }

    #[test]
    fn walls_stop_a_dash() {
        let world = world(20.0, &[wall(3.0)]);
        let mut player = Player::new();
        player.step(&press(ABILITY_1), Some(&world));
        let z = player.state.position[2];
        assert!((z - (3.0 - RADIUS)).abs() < 0.02, "{z}");
        assert!(player.state.grounded);
    }

    /// Un bond passe le bord d'un toit à plat, sans suivre le vide ; en l'air,
    /// il arrête la chute.
    #[test]
    fn a_dash_leaves_a_ledge_level_and_breaks_a_fall() {
        let world = world(4.0, &[]);
        let mut player = Player::new();
        player.step(&press(ABILITY_1), Some(&world));
        assert!(player.state.position[2] > 6.99);
        assert!(!player.state.grounded && player.state.position[1] > -0.1);
        for _ in 0..60 {
            player.step(&press(0), Some(&world));
        }
        let falling = player.state.velocity[1];
        player.step(&press(ABILITY_1), Some(&world));
        assert!(falling < -5.0 && player.state.velocity[1] > -0.5);
    }

    /// Un bond monte et descend les pentes où l'on marche.
    #[test]
    fn a_dash_follows_a_slope() {
        let rise = 10.0 * 20f32.to_radians().tan();
        let slope = [
            [-5.0, 0.0, 1.0],
            [-5.0, rise, 11.0],
            [5.0, rise, 11.0],
            [5.0, 0.0, 1.0],
        ];
        let world = world(20.0, &[slope]);
        let mut player = Player::new();
        player.step(&press(ABILITY_1), Some(&world));
        let [_, y, z] = player.state.position;
        let expected = (z - 1.0) * 20f32.to_radians().tan();
        assert!(z > 5.0 && (y - expected).abs() < 0.1, "{y} {z}");
        assert!(player.state.grounded);
        player.step(&press(0), Some(&world));
        let back = Command {
            forward: -127,
            ..press(ABILITY_1)
        };
        player.step(&back, Some(&world));
        assert!(player.state.position[1] < 0.2 && player.state.grounded);
    }

    /// Un bond qui finit à cheval sur un bord finit dessus.
    #[test]
    fn a_dash_ending_on_an_edge_climbs_it() {
        let edge = blink() + 0.2;
        let roof = [
            [-5.0, 0.4, edge],
            [-5.0, 0.4, 20.0],
            [5.0, 0.4, 20.0],
            [5.0, 0.4, edge],
        ];
        let world = world(3.0, &[roof]);
        let mut player = Player::new();
        player.step(&press(ABILITY_1), Some(&world));
        let [_, y, z] = player.state.position;
        assert!(z > edge - 0.45 && (y - 0.4).abs() < 0.01, "{y} {z}");
        assert!(player.state.grounded);
    }

    /// Des marches au bord biseauté, trop raide pour y tenir : un bond les
    /// monte et les descend d'une traite.
    #[test]
    fn a_dash_climbs_stairs_with_bevelled_edges() {
        let (rise, run, bevel) = (0.15f32, 0.3f32, 0.05f32);
        let quad = |[y0, z0]: [f32; 2], [y1, z1]: [f32; 2]| {
            [[-5.0, y0, z0], [-5.0, y1, z1], [5.0, y1, z1], [5.0, y0, z0]]
        };
        let mut faces = Vec::new();
        for step in 0..40u8 {
            let (y, z) = (f32::from(step) * rise, 1.0 + f32::from(step) * run);
            let edge = [y + rise - 2.0 * bevel, z];
            let top = [y + rise, z + bevel];
            faces.push(quad([y, z], edge));
            faces.push(quad(edge, top));
            faces.push(quad(top, [y + rise, z + run]));
        }
        let world = world(20.0, &faces);
        let mut player = Player::new();
        player.step(&press(ABILITY_1), Some(&world));
        let [_, y, z] = player.state.position;
        assert!((z - blink()).abs() < 0.3, "{z}");
        assert!(y > 2.5 && player.state.grounded, "{y}");
        player.step(&press(0), Some(&world));
        let back = Command {
            forward: -127,
            ..press(ABILITY_1)
        };
        player.step(&back, Some(&world));
        assert!(
            player.state.position[2] < 0.5,
            "{:?}",
            player.state.position
        );
        assert!(player.state.position[1] < 0.2, "{:?}", player.state);
    }

    #[test]
    fn a_rewind_goes_back_the_same_way() {
        let (window, duration) = recall();
        let mut player = Player::new();
        let mut path = Vec::new();
        for step in 0..400 {
            let command = Command {
                forward: 127,
                yaw: step as f32 * 0.01,
                buttons: if step % 100 == 50 { JUMP } else { FIRE },
                ..Command::default()
            };
            player.step(&command, None);
            path.push(player.state.position);
        }
        assert!(player.weapon.ammo < TRACER.weapon.magazine);
        let from = player.state.position;
        let mut command = press(ABILITY_2 | FIRE);
        let mut steps = 0;
        loop {
            let fired = player.step(&command, None);
            steps += 1;
            assert!(!fired.bullet, "pas de tir pendant le retour");
            assert_eq!(fired.ability != 0, steps == 1);
            let near = path.iter().map(|p| distance(p, &player.state.position));
            assert!(near.fold(f32::MAX, f32::min) < 0.3, "hors du chemin");
            if !player.abilities.rewinding() {
                break;
            }
            command.buttons = ABILITY_2 | FIRE | ABILITY_1;
        }
        assert!((steps as f32 * DT - duration).abs() < 2.0 * DT);
        let then = path[path.len() - 1 - (window / DT) as usize];
        assert!(distance(&then, &player.state.position) < 0.8);
        assert!(distance(&from, &player.state.position) > 3.0);
        assert_eq!(player.weapon.ammo, TRACER.weapon.magazine);
        // En recharge : un second appui ne fait rien.
        player.step(&press(0), None);
        assert_eq!(player.step(&press(ABILITY_2), None).ability, 0);
    }

    fn distance(a: &[f32; 3], b: &[f32; 3]) -> f32 {
        let part = |i: usize| (a[i] - b[i]) * (a[i] - b[i]);
        (part(0) + part(1) + part(2)).sqrt()
    }

    /// À peine apparu, on revient au point d'apparition.
    #[test]
    fn an_early_rewind_returns_to_the_start() {
        let mut player = Player::new();
        let run = Command {
            forward: 127,
            ..Command::default()
        };
        for _ in 0..30 {
            player.step(&run, None);
        }
        player.step(&press(ABILITY_2), None);
        while player.abilities.rewinding() {
            player.step(&press(0), None);
        }
        assert!(player.state.position[2] < 0.2, "{:?}", player.state);
    }

    /// Repartir d'un état gardé et rejouer les mêmes commandes redonne
    /// exactement la suite : prédiction, serveur et futurs replays en
    /// dépendent.
    #[test]
    fn replaying_the_same_commands_gives_the_same_state() {
        let world = world(15.0, &[wall(6.0), wall(-9.0)]);
        let commands: Vec<Command> = (0..1500u32)
            .map(|i| {
                let noise = i.wrapping_mul(2_654_435_761) >> 16;
                Command {
                    sequence: i,
                    forward: [127, 0, -127][(i / 40 % 3) as usize],
                    right: [0, 127, -127][(i / 70 % 3) as usize],
                    buttons: [0, FIRE, JUMP, CROUCH, ABILITY_1, ABILITY_2][noise as usize % 6],
                    yaw: noise as f32 * 0.001,
                    ..Command::default()
                }
            })
            .collect();
        let mut live = Player::new();
        let (mut saved, mut used) = (None, 0);
        for (index, command) in commands.iter().enumerate() {
            if index == 700 {
                saved = Some((live.state, live.weapon, live.abilities));
            }
            used |= live.step(command, Some(&world)).ability;
        }
        assert_eq!(used, ABILITY_1 | ABILITY_2);
        let (state, weapon, abilities) = saved.unwrap();
        let mut again = Player {
            state,
            weapon,
            abilities,
        };
        for command in &commands[700..] {
            again.step(command, Some(&world));
        }
        assert_eq!(again.state, live.state);
        assert_eq!(again.weapon, live.weapon);
        assert_eq!(again.abilities, live.abilities);
    }

    #[test]
    fn the_ultimate_charges_and_leaves_once() {
        let mut player = Player::new();
        assert!(!player.step(&press(ULTIMATE), None).ultimate);
        let cost = TRACER.ultimate.as_ref().unwrap().cost;
        player.abilities.earn(&TRACER, cost * 2.0);
        assert_eq!(player.abilities.state.charge, cost);
        // La touche tenue depuis avant ne compte pas.
        assert!(!player.step(&press(ULTIMATE), None).ultimate);
        player.step(&press(0), None);
        assert!(player.step(&press(ULTIMATE), None).ultimate);
        assert!(player.abilities.state.charge < 1.0);
        for _ in 0..100 {
            player.step(&press(0), None);
        }
        let gained = player.abilities.state.charge;
        assert!(
            (gained - PASSIVE_CHARGE * 100.0 * DT).abs() < 0.1,
            "{gained}"
        );
    }
}
