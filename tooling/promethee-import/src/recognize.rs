// SPDX-License-Identifier: MIT
//! Reconnaissance des animations d'un héros.
//!
//! Les fichiers de DataTool n'ont que des numéros. Leur contenu suffit à en
//! retrouver le rôle : vitesse des pieds posés (course, marche accroupie),
//! hauteur du bassin (debout, accroupi), direction de l'arme (en joue, en
//! sprint), durée commune au corps, aux bras et à l'arme (rechargement), recul
//! des mains (tir). `data/animations.toml` passe avant, quand il le faut.

use std::collections::{BTreeMap, BTreeSet};
use std::f32::consts::{PI, TAU};
use std::path::{Path, PathBuf};

use glam::{Mat4, Vec3};

use crate::animations::{LEFT_POINT, WEAPON_POINT, files};
use crate::motion::{Landmarks, Motion, Player, attachment, over};
use crate::owanimclip::{self, Clip};
use crate::owmdl::Model;

/// Une arme qui part de plus loin que ça de l'origine est placée dans le repère
/// des bras, pas dans celui de la main, en mètres.
const AWAY: f32 = 0.3;
/// Écart de durée entre deux animations faites pour aller ensemble.
const SAME: f32 = 0.02;
/// Os bougés au moins par un recul : en dessous, une réaction commune à tous.
const RECOIL_BONES: usize = 20;
/// Recul des mains, en mètres : d'une balle, puis d'un gros projectile.
const KICK: f32 = 0.01;
const BIG_KICK: f32 = 0.1;

/// Point que vise la caméra de la première personne, et de combien un tir peut
/// le bouger, en mètres. Une ruée (le Blink de Tracer) recule aussi les mains,
/// mais elle déplace ce point, sans partir dès sa première image.
const SIGHT_POINT: &str = "hardpoint_000F";
const SIGHT: f32 = 0.005;

/// Façon d'utiliser le fichier choisi.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Use {
    /// Tel quel.
    Whole,
    /// Mouvement relatif, à superposer à l'arrêt.
    Layer,
    /// Seulement sa première image.
    First,
}

/// Nom dans le jeu → fichier et façon de s'en servir.
pub type Roles = BTreeMap<String, (PathBuf, Use)>;

/// Un modèle et ses animations.
pub struct Subject {
    model: Model,
    clips: Vec<Seen>,
}

/// Une animation et ce qu'on en a mesuré.
struct Seen {
    path: PathBuf,
    /// Le jeu range à part les mouvements qui se superposent aux autres.
    layer: bool,
    clip: Clip,
    motion: Option<Motion>,
    /// Direction de l'arme au début (avant : +Z), et sa place.
    aim: Vec3,
    held: Vec3,
    /// Écart de rotation entre le début et la fin, en degrés.
    gap: f32,
    /// Plus grande rotation d'un os, en radians, et plus grand déplacement de
    /// l'arme, en mètres.
    turn: f32,
    travel: f32,
}

impl Seen {
    fn length(&self) -> f32 {
        self.clip.duration()
    }

    fn lasts(&self, other: f32) -> bool {
        (self.length() - other).abs() < SAME
    }

    /// Pose tenue.
    fn still(&self) -> bool {
        let walks = self
            .motion
            .is_some_and(|motion| motion.velocity.length() > 0.2);
        self.turn < 0.02 && self.travel < 0.003 && !walks
    }

    fn aimed(&self) -> bool {
        self.aim.z > 0.93
    }
}

impl Subject {
    pub fn read(path: &Path, model: Model) -> Self {
        let folder = path.parent().unwrap_or(Path::new("."));
        let marks = Landmarks::find(&model);
        let clips = files(&folder.join("Animations")).into_values();
        let clips = clips.filter_map(|path| {
            let clip = owanimclip::read(&std::fs::read(&path).ok()?).ok()?;
            // `Animations/<priorité>/<groupe>/<numéro>` : 4, superposé.
            let priority = path.ancestors().nth(2)?.file_name()?;
            Some(Seen::new(
                &model,
                marks.as_ref(),
                priority == "4",
                clip,
                path,
            ))
        });
        let clips = clips.collect();
        Self { model, clips }
    }

    fn whole(&self) -> impl Iterator<Item = &Seen> {
        self.clips.iter().filter(|seen| !seen.layer)
    }
}

/// Place de l'arme (main droite, puis gauche) à chaque image.
fn hands(model: &Model, clip: &Clip) -> Vec<Vec<Mat4>> {
    let points = [WEAPON_POINT, LEFT_POINT].map(|name| attachment(model, name));
    let points: Vec<_> = points.into_iter().flatten().collect();
    let player = Player::new(model, clip);
    let frames = (0..clip.frames).map(|frame| {
        let world = player.world(frame as f32);
        points
            .iter()
            .map(|(bone, place)| world[*bone] * *place)
            .collect()
    });
    frames.collect()
}

fn at(place: &Mat4) -> Vec3 {
    place.w_axis.truncate()
}

fn ahead(place: &Mat4) -> Vec3 {
    place.transform_vector3(Vec3::Z).normalize_or_zero()
}

impl Seen {
    fn new(
        model: &Model,
        marks: Option<&Landmarks>,
        layer: bool,
        clip: Clip,
        path: PathBuf,
    ) -> Self {
        let hands = hands(model, &clip);
        let first = hands[0].first().copied().unwrap_or(Mat4::IDENTITY);
        let places = hands.iter().filter_map(|hands| hands.first());
        let travel = places.map(|place| at(place).distance(at(&first)));
        let known = |name: &str| model.bones.iter().any(|bone| bone.name == name);
        let turns = clip.bones.iter().filter(|b| known(&b.name)).flat_map(|b| {
            let first = b.rotations.first().map(|(_, turn)| *turn);
            let turns = b.rotations.iter().map(|(_, turn)| *turn);
            turns.filter_map(move |turn| Some(turn.angle_between(first?)))
        });
        Self {
            path,
            layer,
            motion: marks
                .filter(|_| !layer)
                .map(|marks| Motion::of(model, &clip, marks)),
            aim: ahead(&first),
            held: at(&first),
            gap: clip.loop_gap(),
            turn: turns.fold(0.0, f32::max),
            travel: travel.fold(0.0, f32::max),
            clip,
        }
    }
}

/// Le plus petit selon `key` ; à égalité, le premier numéro.
fn best<'a>(seen: impl Iterator<Item = &'a Seen>, key: impl Fn(&Seen) -> f32) -> Option<&'a Seen> {
    seen.min_by(|a, b| {
        key(a)
            .total_cmp(&key(b))
            .then_with(|| a.path.file_name().cmp(&b.path.file_name()))
    })
}

/// Rôles reconnus pour le corps, les bras à la première personne et l'arme.
#[derive(Debug, Default)]
pub struct Hero {
    pub body: Roles,
    pub arms: Roles,
    pub weapon: Roles,
    /// Bras et leur rechargement : ce qui place une arme dans la main
    /// ([`in_hand`]).
    pub hands: Option<(Model, Clip)>,
}

pub fn hero(body: &Subject, arms: Option<&Subject>, weapon: Option<&Subject>) -> Hero {
    let mut found = Hero {
        body: body_roles(body),
        ..Hero::default()
    };
    if let Some(arms) = arms {
        found.arms = arms_roles(arms);
    }
    if let Some(weapon) = weapon {
        pair(body, arms, weapon, &mut found);
    }
    found
}

fn add(roles: &mut Roles, name: &str, seen: Option<&Seen>, way: Use) {
    if let Some(seen) = seen {
        roles.insert(name.to_owned(), (seen.path.clone(), way));
    }
}

fn find<'a>(subject: &'a Subject, roles: &Roles, name: &str) -> Option<&'a Seen> {
    let (path, _) = roles.get(name)?;
    subject.clips.iter().find(|seen| seen.path == *path)
}

/// Mouvement mesuré, à la hauteur de bassin `low..high` (part de celle de la
/// pose de référence).
fn between(seen: &Seen, height: f32, [low, high]: [f32; 2]) -> Option<&Motion> {
    let motion = seen.motion.as_ref()?;
    (low..high)
        .contains(&(motion.pelvis / height))
        .then_some(motion)
}

/// Écart de la tête, des mains et des pieds entre deux poses pareilles, en
/// mètres, et nombre de fois qu'une pose d'arrêt sert au moins.
const POSE: f32 = 0.06;
const SHARED: usize = 4;

/// L'arrêt du héros : la pose en joue, à la hauteur `range`, d'où partent et où
/// reviennent le plus d'animations du jeu (demi-tours, réceptions, coups…). Une
/// pose tenue isolée n'est pas l'arrêt : Tracer en a une, pistolets baissés.
fn hub<'a>(
    body: &'a Subject,
    marks: &Landmarks,
    rest: &Motion,
    [low, high]: [f32; 2],
) -> Option<(&'a Seen, Use)> {
    let weapon = attachment(&body.model, WEAPON_POINT)?;
    // Début et fin de chaque animation, quand ils conviennent.
    let mut poses: Vec<(&Seen, bool, [Vec3; 5])> = Vec::new();
    for seen in body.whole() {
        let player = Player::new(&body.model, &seen.clip);
        for (start, frame) in [(true, 0), (false, seen.clip.frames.saturating_sub(1))] {
            let world = player.world(frame as f32);
            let place = |bone: usize| at(&world[bone]);
            let pelvis = place(marks.pelvis);
            let feet = marks.feet.map(place);
            let grounded = feet[0].y.min(feet[1].y) - rest.ground;
            let aim = ahead(&(world[weapon.0] * weapon.1));
            if (low..high).contains(&(pelvis.y / rest.pelvis))
                && grounded.abs() < 0.04
                && aim.z > 0.93
            {
                let [a, b] = marks.hands.map(place);
                let pose = [place(marks.head), a, b, feet[0], feet[1]];
                poses.push((seen, start, pose.map(|place| place - pelvis)));
            }
        }
    }
    let same = |a: &[Vec3; 5], b: &[Vec3; 5]| a.iter().zip(b).all(|(a, b)| a.distance(*b) < POSE);
    // Une course en boucle a deux fois la même pose, dans un seul fichier.
    let uses = |pose: &[Vec3; 5]| poses.iter().filter(|(.., other)| same(pose, other)).count();
    let mut most = None;
    for (.., pose) in &poses {
        let uses = uses(pose);
        if uses >= SHARED && most.is_none_or(|(best, _)| uses > best) {
            most = Some((uses, *pose));
        }
    }
    let (_, pose) = most?;
    let shared = || {
        let shared = poses
            .iter()
            .filter(|(_, start, other)| *start && same(&pose, other));
        shared.map(|(seen, ..)| *seen)
    };
    let held = best(shared().filter(|seen| seen.still()), |seen| -seen.length());
    let held = held.map(|seen| (seen, Use::Whole));
    held.or_else(|| Some((best(shared(), |seen| seen.turn)?, Use::First)))
}

fn body_roles(body: &Subject) -> Roles {
    let mut roles = Roles::new();
    let Some(marks) = Landmarks::find(&body.model) else {
        return roles;
    };
    let still = Clip {
        fps: 30.0,
        frames: 1,
        bones: Vec::new(),
    };
    let rest = Motion::of(&body.model, &still, &marks);
    let (height, ankle) = (rest.pelvis, rest.ground);
    const UP: [f32; 2] = [0.82, 1.08];
    const LOW: [f32; 2] = [0.4, 0.72];
    let grounded = |motion: &Motion| (motion.ground - ankle).abs() < 0.04;

    // Arrêt : pose tenue, arme en joue, pieds au sol, la plus droite.
    let standing = |range| {
        let held = body.whole().filter(move |seen| {
            let motion = between(seen, height, range);
            seen.still() && seen.aimed() && motion.is_some_and(grounded)
        });
        // La même pose peut exister en plusieurs durées : la plus longue.
        best(held, |seen| {
            let motion = seen.motion.as_ref().map_or(0.0, |motion| motion.pelvis);
            -(motion * 100.0).round() - seen.length() * 0.01
        })
    };
    let idles = [("idle", UP), ("crouch_idle", LOW)].map(|(name, range)| {
        let hub = hub(body, &marks, &rest, range);
        let found = hub.or_else(|| Some((standing(range)?, Use::Whole)));
        if let Some((seen, way)) = found {
            add(&mut roles, name, Some(seen), way);
        }
        found.map(|(seen, _)| seen)
    });
    let idle = idles[0];

    // Déplacements, dans la direction que donnent les pieds posés.
    let moving = |range, [slow, fast]: [f32; 2], aimed: bool, direction: usize| {
        let angle = direction as f32 * PI / 4.0;
        let off = move |motion: &Motion| {
            let turn = motion.velocity.x.atan2(motion.velocity.z) - angle;
            ((turn + PI).rem_euclid(TAU) - PI).abs()
        };
        let moves = body.whole().filter(move |seen| {
            between(seen, height, range).is_some_and(|motion| {
                let speed = motion.velocity.length();
                seen.gap < 6.0
                    && seen.aimed() == aimed
                    && (slow..fast).contains(&speed)
                    && off(motion) < PI / 5.0
            })
        });
        // Plusieurs cycles d'affilée durent plus longtemps.
        best(moves, move |seen| {
            seen.motion.as_ref().map_or(PI, off) + seen.length()
        })
    };
    for direction in 0..8 {
        let run = moving(UP, [3.8, 12.0], true, direction);
        add(&mut roles, &format!("run_{direction}"), run, Use::Whole);
        let crouch = moving(LOW, [2.0, 5.0], true, direction);
        add(
            &mut roles,
            &format!("crouch_{direction}"),
            crouch,
            Use::Whole,
        );
        if matches!(direction, 0 | 1 | 7) {
            let sprint = moving(UP, [5.0, 14.0], false, direction);
            add(
                &mut roles,
                &format!("sprint_{direction}"),
                sprint,
                Use::Whole,
            );
        }
    }

    leaps(body, &marks, &still, &mut roles);
    if let Some(idle) = idle {
        recoils(body, idle, &mut roles);
    }
    roles
}

/// Sauts : un par direction, et un sur place. Chacun est une chaîne d'animations :
/// l'envol, où les jambes se replient, puis la chute, une pose tenue qui
/// continue sa fin. Au départ, les jambes traînent à l'opposé du mouvement.
fn leaps(body: &Subject, marks: &Landmarks, still: &Clip, roles: &mut Roles) {
    let legs = |clip: &Clip, frame: u32| {
        let world = Player::new(&body.model, clip).world(frame as f32);
        marks
            .feet
            .map(|foot| at(&world[foot]) - at(&world[marks.pelvis]))
    };
    let reach = legs(still, 0)[0].length();
    let mean = |legs: [Vec3; 2]| (legs[0].length() + legs[1].length()) * 0.5 / reach;
    let on_the_spot = |seen: &Seen| {
        let speed = seen.motion.map_or(9.0, |motion| motion.velocity.length());
        speed < 1.5
    };
    let falls: Vec<(&Seen, [Vec3; 2])> = body
        .whole()
        .filter(|seen| seen.length() < 0.08 && seen.clip.frames <= 2)
        .map(|seen| (seen, legs(&seen.clip, 0)))
        .collect();
    // Le jeu numérote à la suite ce qui a été fait ensemble.
    let number = |seen: &Seen| {
        let name = seen.path.file_stem().and_then(|name| name.to_str());
        name.and_then(|name| i64::from_str_radix(name, 16).ok())
            .unwrap_or(0)
    };
    // Envol, chute, et direction en huitièmes de tour (`None` : sur place).
    let mut found = Vec::new();
    for seen in body.whole().filter(|s| (0.35..0.6).contains(&s.length())) {
        let last = seen.clip.frames as u32 - 1;
        let (start, end) = (legs(&seen.clip, 0), legs(&seen.clip, last));
        let folded = (1..last).map(|frame| mean(legs(&seen.clip, frame)));
        let folded = folded.fold(f32::MAX, f32::min);
        if !on_the_spot(seen) || mean(start) < 0.75 || folded > 0.8 * mean(start) {
            continue;
        }
        let far = |legs: &[Vec3; 2]| legs[0].distance(end[0]) + legs[1].distance(end[1]);
        let next = falls.iter().filter(|(_, legs)| far(legs) < 0.75 * reach);
        let next = next.min_by_key(|(fall, _)| (number(fall) - number(seen)).abs());
        let Some((fall, _)) = next else { continue };
        let trail = ((start[0] + start[1]) * 0.5).with_y(0.0);
        let turn = (-trail.x).atan2(-trail.z).rem_euclid(TAU) / (PI / 4.0);
        let way = (trail.length() > 0.15 * reach).then_some(turn);
        found.push((seen, *fall, way));
    }
    // En sprint, l'arme n'est pas en joue.
    for (aimed, jump, fall) in [
        (true, "jump", "fall"),
        (false, "sprint_jump", "sprint_fall"),
    ] {
        let kind = || found.iter().filter(move |(seen, ..)| seen.aimed() == aimed);
        // Quatre directions seulement : elles sont à angle droit.
        let ways: BTreeSet<usize> = kind()
            .filter_map(|(.., way)| (*way).map(|way| way.round() as usize % 8))
            .collect();
        let step = if aimed && ways.len() < 5 { 2.0 } else { 1.0 };
        let mut best: BTreeMap<String, (f32, &Seen, &Seen)> = BTreeMap::new();
        for (leap, fall, way) in kind() {
            let (name, off) = match way {
                None => (String::new(), 0.0),
                Some(way) => {
                    let near = (way / step).round() * step;
                    (format!("_{}", near as usize % 8), (way - near).abs())
                }
            };
            if best.get(&name).is_none_or(|(other, ..)| off < *other) {
                best.insert(name, (off, leap, fall));
            }
        }
        for (name, (_, leap, down)) in best {
            add(roles, &format!("{jump}{name}"), Some(leap), Use::Whole);
            add(roles, &format!("{fall}{name}"), Some(down), Use::First);
        }
    }
}

fn arms_roles(arms: &Subject) -> Roles {
    let mut roles = Roles::new();
    // Arrêt : pose tenue la mieux en joue.
    let held = arms
        .whole()
        .filter(|seen| seen.still() && seen.aim.z > 0.97);
    let Some(idle) = best(held, Seen::length) else {
        return roles;
    };
    add(&mut roles, "idle", Some(idle), Use::Whole);
    // Marche : la boucle qui bouge le plus, sans quitter la pose.
    let loops = |low: f32, high: f32| {
        arms.whole().filter(move |seen| {
            !seen.still()
                && seen.gap < 0.5
                && (0.4..1.0).contains(&seen.length())
                && seen.aim.z > low
                && seen.aim.z <= high
        })
    };
    let walk = loops(0.97, 1.0).filter(|seen| seen.turn < 0.35 && seen.travel < 0.08);
    add(
        &mut roles,
        "run",
        best(walk, |seen| -seen.travel),
        Use::Whole,
    );
    // Course : l'arme en travers, dans une boucle.
    let run =
        loops(0.7, 0.95).filter(|seen| seen.travel > 0.03 && seen.held.distance(idle.held) < 0.15);
    add(&mut roles, "sprint", best(run, Seen::length), Use::Whole);
    recoils(arms, idle, &mut roles);
    roles
}

/// Reculs : les mains partent en arrière sans que l'arme dévie, puis
/// reviennent.
fn recoils(subject: &Subject, idle: &Seen, roles: &mut Roles) {
    let base = hands(&subject.model, &idle.clip);
    let layers = subject
        .clips
        .iter()
        .filter(|seen| seen.layer && seen.length() < 1.0 && seen.clip.bones.len() >= RECOIL_BONES);
    let sight = attachment(&subject.model, SIGHT_POINT)
        .map(|(bone, _)| subject.model.bones[bone].name.as_str());
    let kicks: Vec<(&Seen, f32)> = layers
        .map(|seen| {
            let mut tracks = seen.clip.bones.iter();
            let tracks = tracks.find(|tracks| Some(tracks.name.as_str()) == sight);
            let mut moves = tracks.into_iter().flat_map(|tracks| &tracks.positions);
            (seen, moves.all(|(_, by)| by.length() < SIGHT))
        })
        .filter_map(|(seen, aimed)| {
            let frames = hands(
                &subject.model,
                &over(&subject.model, &idle.clip, &seen.clip),
            );
            let away = |frame: &[Mat4]| {
                let pairs = frame.iter().zip(&base[0]);
                pairs
                    .map(|(now, idle)| at(now).distance(at(idle)))
                    .fold(0.0, f32::max)
            };
            let peak = frames.iter().max_by(|a, b| away(a).total_cmp(&away(b)))?;
            // Le coup part à la première image, ou presque sans décalage.
            let sudden = away(&frames[0]) > 0.9 * away(peak);
            let settled = aimed && away(&frames[0]) < 0.03;
            if away(frames.last()?) > 0.01 || !(sudden || settled) {
                return None;
            }
            let mut kick = f32::MAX;
            for (now, idle) in peak.iter().zip(&base[0]) {
                let back = -(at(now) - at(idle)).dot(ahead(idle));
                let steady = ahead(now).dot(ahead(idle)) > 0.98;
                kick = kick.min(if steady { back } else { 0.0 });
            }
            (kick > KICK && kick < f32::MAX).then_some((seen, kick))
        })
        .collect();
    let of = |seen: &Seen| {
        let kick = kicks.iter().find(|(other, _)| other.path == seen.path);
        kick.map_or(0.0, |(_, kick)| *kick)
    };
    let round = |kick: f32| (kick * 200.0).round();
    let sized = |big: bool| {
        let kicks = kicks
            .iter()
            .filter(move |(_, kick)| (*kick >= BIG_KICK) == big);
        kicks.map(|(seen, _)| *seen)
    };
    let fire = best(sized(false), |seen| round(of(seen)));
    if fire.is_some() {
        add(roles, "fire", fire, Use::Layer);
        let rocket = best(sized(true), |seen| -round(of(seen)));
        add(roles, "rocket", rocket, Use::Layer);
        return;
    }
    // Une seule arme, qui recule beaucoup, en plusieurs variantes : la plus
    // droite.
    let stray = |seen: &Seen| {
        let frames = hands(
            &subject.model,
            &over(&subject.model, &idle.clip, &seen.clip),
        );
        let aside = frames.iter().flat_map(|frame| frame.iter().zip(&base[0]));
        let aside = aside.map(|(now, idle)| {
            (at(now) - at(idle))
                .reject_from_normalized(ahead(idle))
                .length()
        });
        round(aside.fold(0.0, f32::max))
    };
    add(roles, "fire", best(sized(true), stray), Use::Layer);
}

/// Ce qui se reconnaît à plusieurs : le rechargement dure pareil pour l'arme
/// et pour qui la tient.
fn pair(body: &Subject, arms: Option<&Subject>, weapon: &Subject, found: &mut Hero) {
    // Une pièce tourne franchement : chargeur, culasse, ou l'arme entière.
    let reloads: Vec<&Seen> = weapon
        .clips
        .iter()
        .filter(|seen| seen.length() > 0.8 && seen.turn > 1.0)
        .collect();
    let paired = |seen: &Seen| reloads.iter().any(|reload| reload.lasts(seen.length()));
    let start = |seen: &Seen| {
        let world = Player::new(&weapon.model, &seen.clip).world(0.0);
        world.first().map_or(Vec3::ZERO, at)
    };
    let steady = |seen: &Seen| {
        let player = Player::new(&weapon.model, &seen.clip);
        let first = player.world(0.0)[0];
        let frames = (0..seen.clip.frames).map(|frame| player.world(frame as f32)[0]);
        frames
            .map(|now| at(&now).distance(at(&first)) + ahead(&now).distance(ahead(&first)))
            .fold(0.0, f32::max)
    };

    let idle = find(body, &found.body, "idle").and_then(|seen| seen.motion);
    if let Some(idle) = idle {
        let acting = |range: [f32; 2]| {
            let acts = body.whole().filter(move |seen| {
                let motion = between(seen, idle.pelvis, range);
                seen.aimed()
                    && seen.gap < 10.0
                    && motion.is_some_and(|m| m.gesture > 0.15 && m.velocity.length() < 0.5)
            });
            best(acts.filter(|seen| paired(seen)), |seen| {
                seen.motion
                    .as_ref()
                    .map_or(1.0, |m| (m.pelvis - idle.pelvis).abs())
            })
        };
        let reload = acting([0.9, 1.1]);
        add(&mut found.body, "reload", reload, Use::Whole);
        // Sans pose accroupie : celle où commence le rechargement accroupi.
        if !found.body.contains_key("crouch_idle") {
            add(
                &mut found.body,
                "crouch_idle",
                acting([0.4, 0.75]),
                Use::First,
            );
        }
        if let Some(reload) = reload {
            let same = reloads
                .iter()
                .copied()
                .filter(|seen| seen.lasts(reload.length()));
            let same = best(same, |seen| if seen.layer { 1.0 } else { 0.0 });
            let way = same.map_or(
                Use::Whole,
                |seen| if seen.layer { Use::Layer } else { Use::Whole },
            );
            add(&mut found.weapon, "reload_body", same, way);
        }
    }
    let holding = arms.and_then(|arms| Some((arms, find(arms, &found.arms, "idle")?)));
    if let Some((arms, idle)) = holding {
        let base = hands(&arms.model, &idle.clip)[0].clone();
        let whirl = |seen: &Seen| {
            let frames = hands(&arms.model, &seen.clip);
            let off = frames
                .iter()
                .filter_map(|frame| Some(ahead(frame.first()?).dot(ahead(base.first()?))));
            off.fold(1.0, f32::min)
        };
        let acts = arms
            .whole()
            .filter(|seen| seen.aim.z > 0.97 && seen.gap < 10.0 && seen.turn > 1.0 && paired(seen));
        let reload = best(acts, whirl);
        add(&mut found.arms, "reload", reload, Use::Whole);
        found.hands = reload.map(|reload| (arms.model.clone(), reload.clip.clone()));
        if let Some(reload) = reload {
            let same = || {
                reloads
                    .iter()
                    .copied()
                    .filter(|seen| !seen.layer && seen.lasts(reload.length()))
            };
            // L'arme reste en main, ou l'animation la place elle-même : une par
            // main, qui commence là où cette main la tient.
            let right = base.first().map_or(Vec3::ZERO, at);
            let near = |hand: Vec3| {
                move |seen: &Seen| {
                    let from = start(seen);
                    if from.length() < AWAY {
                        steady(seen)
                    } else {
                        from.distance(hand)
                    }
                }
            };
            add(
                &mut found.weapon,
                "reload",
                best(same(), near(right)),
                Use::Whole,
            );
            // Une seule arme : les deux points d'attache sont au même endroit.
            let left = base
                .get(1)
                .map(at)
                .filter(|left| left.distance(right) > 0.1);
            if let Some(left) = left {
                let other = same().filter(|seen| start(seen).distance(left) < 0.05);
                add(
                    &mut found.weapon,
                    "reload_left",
                    best(other, near(left)),
                    Use::Whole,
                );
            }
        }
    }

    // Tir : une pièce coulisse, aussi longtemps que le recul de qui la tient.
    let kicked: Vec<f32> = [
        find(body, &found.body, "fire"),
        arms.and_then(|arms| find(arms, &found.arms, "fire")),
    ]
    .into_iter()
    .flatten()
    .map(Seen::length)
    .collect();
    let slides = |seen: &Seen| {
        let known = |name: &str| weapon.model.bones.iter().any(|bone| bone.name == name);
        let bones = seen.clip.bones.iter().filter(|bone| known(&bone.name));
        let moves = bones.flat_map(|bone| {
            let first = bone.positions.first().map(|(_, place)| *place);
            bone.positions
                .iter()
                .filter_map(move |(_, place)| Some(place.distance(first?)))
        });
        moves.fold(0.0, f32::max)
    };
    let shots = weapon.clips.iter().filter(|seen| {
        seen.length() < 1.0
            && seen.turn < 0.1
            && slides(seen) > 0.03
            && kicked.iter().any(|length| seen.lasts(*length))
    });
    let fire = best(shots, |seen| -(slides(seen) * 50.0).round());
    let way = |seen: Option<&Seen>| {
        seen.map_or(
            Use::Whole,
            |seen| if seen.layer { Use::Layer } else { Use::Whole },
        )
    };
    add(&mut found.weapon, "fire", fire, way(fire));
    if found.body.contains_key("rocket") || found.arms.contains_key("rocket") {
        let big = weapon.clips.iter().filter(|seen| {
            seen.layer && seen.length() < 1.0 && seen.turn > 0.1 && slides(seen) > 0.05
        });
        add(
            &mut found.weapon,
            "rocket",
            best(big, |seen| -slides(seen)),
            Use::Layer,
        );
    }
    let held = weapon
        .whole()
        .filter(|seen| seen.turn < 0.01 && slides(seen) < 0.001);
    match best(held, Seen::length) {
        Some(idle) => add(&mut found.weapon, "idle", Some(idle), Use::Whole),
        None => add(
            &mut found.weapon,
            "idle",
            fire.filter(|seen| !seen.layer),
            Use::First,
        ),
    }
}

/// Ramène dans la main (`point`) une arme que son animation place dans le repère
/// des bras. Renvoie faux, sans rien changer, si elle n'en a pas besoin.
pub fn in_hand(
    weapon: &Model,
    clip: &mut Clip,
    (arms, action): &(Model, Clip),
    point: &str,
) -> bool {
    let root = weapon.bones.iter().position(|bone| bone.parent.is_none());
    let (Some(root), Some((bone, place))) = (root, attachment(arms, point)) else {
        return false;
    };
    let player = Player::new(weapon, clip);
    if at(&player.world(0.0)[root]).length() < AWAY {
        return false;
    }
    let hands = Player::new(arms, action);
    let places = (0..clip.frames as u32).map(|frame| {
        let same = frame as f32 / clip.fps * action.fps;
        let hand = hands.world(same)[bone] * place;
        (frame, hand.inverse() * player.world(frame as f32)[root])
    });
    let places: Vec<(u32, Mat4)> = places.collect();
    let name = &weapon.bones[root].name;
    let Some(tracks) = clip.bones.iter_mut().find(|tracks| tracks.name == *name) else {
        return false;
    };
    let turn = |place: &Mat4| place.to_scale_rotation_translation().1;
    tracks.rotations = places
        .iter()
        .map(|(frame, place)| (*frame, turn(place)))
        .collect();
    tracks.positions = places
        .iter()
        .map(|(frame, place)| (*frame, at(place)))
        .collect();
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owanimclip::BoneTracks;
    use crate::owmdl::{Bone, Hardpoint};
    use glam::Quat;

    const FPS: f32 = 30.0;

    /// Os (nom, parent, place dans le modèle) et points d'attache (nom, os).
    fn model(bones: &[(&str, Option<usize>, Vec3)], points: &[(&str, usize)]) -> Model {
        let bone = |&(name, parent, place): &(&str, Option<usize>, Vec3)| Bone {
            name: name.into(),
            parent,
            translation: place - parent.map_or(Vec3::ZERO, |parent| bones[parent].2),
            scale: Vec3::ONE,
            rotation: Quat::IDENTITY,
        };
        let point = |&(name, bone): &(&str, usize)| Hardpoint {
            name: name.into(),
            bone: bones[bone].0.into(),
            position: bones[bone].2,
            rotation: Quat::IDENTITY,
        };
        Model {
            bones: bones.iter().map(bone).collect(),
            hardpoints: points.iter().map(point).collect(),
            ..Model::default()
        }
    }

    fn places(name: &str, frames: u32, at: impl Fn(u32) -> Vec3) -> BoneTracks {
        BoneTracks {
            name: name.into(),
            positions: (0..frames).map(|frame| (frame, at(frame))).collect(),
            ..BoneTracks::default()
        }
    }

    fn turns(name: &str, frames: u32, at: impl Fn(u32) -> Quat) -> BoneTracks {
        BoneTracks {
            name: name.into(),
            rotations: (0..frames).map(|frame| (frame, at(frame))).collect(),
            ..BoneTracks::default()
        }
    }

    /// Animations : (nom, couche, images, pistes).
    fn subject(model: Model, clips: Vec<(&str, bool, usize, Vec<BoneTracks>)>) -> Subject {
        let marks = Landmarks::find(&model);
        let clips = clips.into_iter().map(|(name, layer, frames, bones)| {
            let clip = Clip {
                fps: FPS,
                frames,
                bones,
            };
            Seen::new(&model, marks.as_ref(), layer, clip, name.into())
        });
        let clips = clips.collect();
        Subject { model, clips }
    }

    fn names(roles: &Roles) -> Vec<(&str, &str, Use)> {
        let roles = roles.iter();
        roles
            .map(|(role, (path, way))| (role.as_str(), path.to_str().unwrap(), *way))
            .collect()
    }

    fn person() -> Model {
        let mut bones = vec![
            ("racine", None, Vec3::ZERO),
            ("bassin", Some(0), Vec3::Y),
            ("buste", Some(1), Vec3::Y * 1.25),
            ("cou", Some(2), Vec3::Y * 1.5),
            ("tête", Some(3), Vec3::Y * 1.65),
        ];
        let sides = [
            (
                1.0,
                [
                    "bras_g", "coude_g", "main_g", "hanche_g", "genou_g", "pied_g",
                ],
            ),
            (
                -1.0,
                [
                    "bras_d", "coude_d", "main_d", "hanche_d", "genou_d", "pied_d",
                ],
            ),
        ];
        for (side, [arm, elbow, hand, hip, knee, foot]) in sides {
            let first = bones.len();
            bones.extend([
                (arm, Some(2), Vec3::new(0.18 * side, 1.45, 0.0)),
                (elbow, Some(first), Vec3::new(0.36 * side, 1.3, 0.0)),
                (hand, Some(first + 1), Vec3::new(0.54 * side, 1.12, 0.0)),
                (hip, Some(1), Vec3::new(0.1 * side, 0.95, 0.0)),
                (knee, Some(first + 3), Vec3::new(0.1 * side, 0.5, 0.0)),
                (foot, Some(first + 4), Vec3::new(0.1 * side, 0.1, 0.0)),
            ]);
        }
        model(&bones, &[(WEAPON_POINT, 13)])
    }

    /// Les pieds reculent à la vitesse du corps, puis reviennent en l'air.
    fn walk(velocity: Vec3) -> Vec<BoneTracks> {
        let foot = |name, late: u32| {
            places(name, 17, move |frame| {
                let step = (frame + late) % 16;
                let (part, lift) = if step < 8 {
                    (step as f32, 0.0)
                } else {
                    (16.0 - step as f32, 0.2)
                };
                Vec3::Y * (lift - 0.4) - velocity / FPS * (part - 4.0)
            })
        };
        vec![foot("pied_g", 0), foot("pied_d", 8)]
    }

    #[test]
    fn a_body_is_read_from_its_feet_and_its_height() {
        let low = |height: f32, lift: f32| {
            let mut tracks = vec![places("bassin", 1, move |_| Vec3::Y * height)];
            // Les pieds restent à `lift` du sol, le bassin descend.
            for foot in ["pied_g", "pied_d"] {
                tracks.push(places(foot, 1, move |_| Vec3::Y * (0.6 - height + lift)));
            }
            tracks
        };
        let aside = |mut tracks: Vec<BoneTracks>| {
            tracks.push(turns("main_d", 1, |_| Quat::from_rotation_y(0.8)));
            tracks
        };
        // Pieds à `trail` du bassin, jambes longues de `length`.
        let legs = |trail: Vec3, length: f32| {
            let feet = ["pied_g", "pied_d"];
            let foot = |name| places(name, 1, move |_| trail + Vec3::Y * (0.6 - length - 0.1));
            feet.map(foot).to_vec()
        };
        // Un envol : les jambes traînent, se replient, puis redescendent.
        let leap = |trail: Vec3| {
            let feet = ["pied_g", "pied_d"];
            let foot = |name| {
                places(name, 15, move |frame| match frame {
                    0 => trail - Vec3::Y * 0.4,
                    1..10 => Vec3::ZERO,
                    _ => Vec3::Y * -0.3,
                })
            };
            feet.map(foot).to_vec()
        };
        let clips = vec![
            ("arrêt", false, 61, Vec::new()),
            ("court", false, 31, Vec::new()),
            ("accroupi", false, 31, low(0.6, 0.0)),
            ("9", false, 15, leap(Vec3::ZERO)),
            ("A", false, 2, legs(Vec3::ZERO, 0.8)),
            ("20", false, 15, leap(Vec3::NEG_Z * 0.4)),
            ("21", false, 2, legs(Vec3::ZERO, 0.8)),
            ("30", false, 15, leap(Vec3::NEG_X * 0.4)),
            ("31", false, 2, legs(Vec3::ZERO, 0.8)),
            ("avant", false, 17, walk(Vec3::Z * 6.0)),
            ("gauche", false, 17, walk(Vec3::X * 6.0)),
            ("lent", false, 17, walk(Vec3::Z * 1.5)),
            ("sprint", false, 17, aside(walk(Vec3::Z * 9.0))),
        ];
        let found = hero(&subject(person(), clips), None, None);
        let whole = |role, name| (role, name, Use::Whole);
        assert_eq!(
            names(&found.body),
            [
                whole("crouch_idle", "accroupi"),
                ("fall", "A", Use::First),
                ("fall_0", "21", Use::First),
                ("fall_2", "31", Use::First),
                whole("idle", "arrêt"),
                whole("jump", "9"),
                whole("jump_0", "20"),
                whole("jump_2", "30"),
                whole("run_0", "avant"),
                whole("run_2", "gauche"),
                whole("sprint_0", "sprint"),
            ]
        );
    }

    /// Une arme dans chaque main : son rechargement la place dans le repère des
    /// bras, là où sont les mains.
    #[test]
    fn two_weapons_are_matched_with_their_hands() {
        let hands = [Vec3::new(-0.2, 1.4, 0.4), Vec3::new(0.2, 1.4, 0.4)];
        let bones = [
            ("racine", None, Vec3::ZERO),
            ("d", Some(0), hands[0]),
            ("g", Some(0), hands[1]),
        ];
        let arms = model(&bones, &[(WEAPON_POINT, 1), (LEFT_POINT, 2)]);
        let away = |side: usize| {
            move |frame: u32| hands[side] + Vec3::Y * 0.2 * (frame as f32 * 0.1).sin()
        };
        let spin = |frame: u32| Quat::from_rotation_x(frame as f32 / 31.0 * std::f32::consts::TAU);
        let move_hands = |frames, at: fn(u32) -> Vec3, pad: usize| {
            let mut tracks = vec![places("d", frames, at), places("g", frames, at)];
            tracks.extend((0..pad).map(|_| BoneTracks::default()));
            tracks
        };
        let back = |depth: f32| {
            let mut tracks = move_hands(8, |_| Vec3::ZERO, RECOIL_BONES);
            for hand in &mut tracks[..2] {
                hand.positions[2].1 = Vec3::NEG_Z * depth;
            }
            tracks
        };
        let mut reload = vec![places("d", 32, away(0)), places("g", 32, away(1))];
        reload.push(turns("autre", 32, spin));
        reload[0].rotations = (0..32).map(|frame| (frame, spin(frame))).collect();
        let arms = subject(
            arms,
            vec![
                ("arrêt", false, 61, Vec::new()),
                ("recharge", false, 32, reload),
                ("tir", true, 8, back(0.05)),
                ("roquette", true, 8, back(0.2)),
            ],
        );
        let gun = model(
            &[("arme", None, Vec3::ZERO), ("culasse", Some(0), Vec3::Z)],
            &[],
        );
        let held = |side: usize| {
            let mut root = places("arme", 32, away(side));
            root.rotations = (0..32).map(|frame| (frame, spin(frame))).collect();
            vec![root]
        };
        let slide = |frame: u32| Vec3::Z * if frame == 2 { 0.9 } else { 1.0 };
        let gun = subject(
            gun,
            vec![
                ("droite", false, 32, held(0)),
                ("gauche", false, 32, held(1)),
                ("coup", false, 8, vec![places("culasse", 8, slide)]),
            ],
        );
        let body = subject(Model::default(), Vec::new());
        let found = hero(&body, Some(&arms), Some(&gun));
        assert_eq!(
            names(&found.arms),
            [
                ("fire", "tir", Use::Layer),
                ("idle", "arrêt", Use::Whole),
                ("reload", "recharge", Use::Whole),
                ("rocket", "roquette", Use::Layer),
            ]
        );
        assert_eq!(
            names(&found.weapon),
            [
                ("fire", "coup", Use::Whole),
                ("idle", "coup", Use::First),
                ("reload", "droite", Use::Whole),
                ("reload_left", "gauche", Use::Whole),
            ]
        );
        // Ramenée dans la main qui la tient, elle n'en bouge plus.
        let mut clip = gun.clips[0].clip.clone();
        let hands = found.hands.as_ref().unwrap();
        assert!(in_hand(&gun.model, &mut clip, hands, WEAPON_POINT));
        for frame in 0..32 {
            let root = Player::new(&gun.model, &clip).world(frame as f32)[0];
            assert!(root.abs_diff_eq(Mat4::IDENTITY, 1e-4), "{frame} : {root}");
        }
        // Déjà dans la main : rien à faire.
        assert!(!in_hand(&gun.model, &mut clip, hands, WEAPON_POINT));
    }

    /// Les pistolets de Tracer partent en arrière d'un coup, l'œil compris ; sa
    /// ruée aussi le déplace, mais après sa première image.
    #[test]
    fn a_sudden_kick_is_a_shot_but_a_dash_is_not() {
        let bones = [
            ("racine", None, Vec3::ZERO),
            ("d", Some(0), Vec3::new(-0.2, 1.4, 0.4)),
            ("œil", Some(0), Vec3::Y * 1.5),
        ];
        let arms = model(&bones, &[(WEAPON_POINT, 1), (SIGHT_POINT, 2)]);
        let back = |start: usize, aside: f32| {
            let by = move |frame: u32| match frame.checked_sub(start as u32) {
                Some(0) => Vec3::new(aside, 0.0, -0.11),
                Some(1) => Vec3::NEG_Z * 0.02,
                _ => Vec3::ZERO,
            };
            let mut tracks = vec![places("d", 8, by), places("œil", 8, by)];
            tracks.extend((0..RECOIL_BONES).map(|_| BoneTracks::default()));
            tracks
        };
        let clips = vec![
            ("arrêt", false, 61, Vec::new()),
            ("ruée", true, 8, back(1, 0.0)),
            ("tir de travers", true, 8, back(0, 0.02)),
            ("tir droit", true, 8, back(0, 0.0)),
        ];
        let body = subject(Model::default(), Vec::new());
        let found = hero(&body, Some(&subject(arms, clips)), None);
        assert_eq!(
            names(&found.arms),
            [
                ("fire", "tir droit", Use::Layer),
                ("idle", "arrêt", Use::Whole),
            ]
        );
    }

    /// Une pose tenue que rien ne relie au reste n'est pas l'arrêt.
    #[test]
    fn the_idle_is_the_pose_other_clips_return_to() {
        let elbow = |angle: f32| turns("coude_d", 1, move |_| Quat::from_rotation_z(angle));
        // Penche la tête, puis revient, coude plié : deux fois la même pose.
        let gesture = |angle: f32| {
            let nod = |frame: u32| Quat::from_rotation_x(if frame == 5 { angle } else { 0.0 });
            let bent = turns("coude_d", 1, |_| Quat::from_rotation_z(0.6));
            vec![bent, turns("buste", 11, nod)]
        };
        let clips = vec![
            ("isolée", false, 61, vec![elbow(0.0)]),
            ("salut", false, 11, gesture(0.6)),
            ("signe", false, 11, gesture(0.4)),
        ];
        let found = hero(&subject(person(), clips), None, None);
        assert_eq!(names(&found.body)[0], ("idle", "signe", Use::First));
    }

    /// Une marche prêtée par un autre héros reprend les bras de la course ;
    /// celle du héros n'est pas touchée.
    #[test]
    fn borrowed_walks_hold_the_weapon_like_the_run() {
        let model = person();
        let marks = Landmarks::find(&model).unwrap();
        let clip = |bones| Clip {
            fps: FPS,
            frames: 5,
            bones,
        };
        let arm = |angle: f32| turns("bras_g", 1, move |_| Quat::from_rotation_y(angle));
        let hips = |angle: f32| turns("bassin", 1, move |_| Quat::from_rotation_y(angle));
        let run = clip(vec![arm(-1.0), hips(0.3)]);
        let mut own = clip(vec![arm(-1.0), hips(-0.5)]);
        let before = own.clone();
        assert!(!crate::motion::hold(&model, &mut own, &marks, &run));
        assert_eq!(own, before);

        let mut other = clip(vec![arm(0.5), hips(-0.5)]);
        assert!(crate::motion::hold(&model, &mut other, &marks, &run));
        let [ours, theirs] = [&other, &run].map(|clip| Player::new(&model, clip).world(3.0));
        let feet = Player::new(&model, &before).world(3.0);
        for bone in [marks.head, marks.hands[0], marks.hands[1]] {
            assert!(at(&ours[bone]).distance(at(&theirs[bone])) < 1e-4);
        }
        assert!(at(&ours[marks.feet[0]]).distance(at(&feet[marks.feet[0]])) < 1e-4);
    }
}
