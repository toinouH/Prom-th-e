// SPDX-License-Identifier: MIT
//! Banques de sons Wwise (`.bnk`) : comment un son choisit et mélange ses
//! enregistrements.
//!
//! Une banque est une liste d'objets numérotés. Un événement a des actions, qui
//! jouent un objet : un enregistrement, ou un conteneur (au hasard, en couches,
//! selon le lieu) d'autres objets. Volume et hauteur s'ajoutent d'un étage à
//! l'autre, jusqu'aux tables de mixage du dessus. Version lue : 145 (Wwise
//! 2022.1), celle du jeu.
//!
//! Ce qui dépend d'une variable du jeu (cadence, munitions…) est lu comme si
//! elle valait zéro ; les filtres et les boucles sans fin sont laissés de côté.

use std::collections::HashMap;

use client_assets::sounds::{Curve, Node, Play};

use crate::reader::{ReadResult, Reader};

const VERSION: u32 = 145;

/// Numéros des réglages d'un objet.
const VOLUME: u8 = 0x00;
const PITCH: u8 = 0x02;
const GAIN: u8 = 0x06;
const LOOP: u8 = 0x3A;
const DELAY: u8 = 0x3B;
const ATTENUATION: u8 = 0x46;

/// Étages d'un son, au plus.
const DEEPEST: usize = 20;
/// Prises gardées d'un tirage au hasard : au-delà, l'oreille ne compte plus, mais
/// la mémoire si.
const VARIANTS: usize = 5;
/// Silence, en décibels.
const SILENT: f32 = -60.0;

/// Nom d'une variable ou d'un choix, tel que Wwise le range (FNV-1).
const fn hash(name: &str) -> u32 {
    let (bytes, mut hash, mut index) = (name.as_bytes(), 2_166_136_261_u32, 0);
    while index < bytes.len() {
        hash = hash.wrapping_mul(16_777_619) ^ bytes[index] as u32;
        index += 1;
    }
    hash
}

const DISTANCE: u32 = hash("distance");
/// Queue d'un tir, selon le lieu, et les lieux que l'on sait reconnaître.
const TAIL: u32 = hash("weapon_tail");
const PLACES: [&str; 7] = [
    "outdoor",
    "outdoor_urban",
    "indoor",
    "indoor_tight",
    "indoor_large",
    "indoor_giant",
    "indoor_tunnel",
];

type Points = Vec<[f32; 2]>;

/// Ce que tous les objets sonores ont en commun.
#[derive(Clone, Debug, Default, PartialEq)]
struct Common {
    parent: u32,
    volume: [f32; 2],
    pitch: [f32; 2],
    delay: [f32; 2],
    /// Volume quand les variables du jeu valent zéro, en décibels.
    rest: f32,
    /// Et selon la distance, s'il y a lieu.
    far: Option<Curve>,
    /// Tourne sans fin : le jeu l'arrête quand l'action finit.
    endless: bool,
    /// Atténuation, si l'objet a la sienne ; sinon, celle de son parent.
    attenuation: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
enum Object {
    /// Actions.
    Event(Vec<u32>),
    /// L'objet à jouer.
    Start(u32),
    Recording(Common, u32),
    /// Au hasard ; vrai : sans fin, à la cadence du tir.
    Random(Common, Vec<u32>, bool),
    Switch(Common, u32, u32, Vec<(u32, Vec<u32>)>),
    Mixer(Common),
    Layers(Common, Vec<u32>, HashMap<u32, Curve>),
    Attenuation(Curve),
}

impl Object {
    fn common(&self) -> Option<&Common> {
        match self {
            Self::Recording(common, _)
            | Self::Random(common, ..)
            | Self::Switch(common, ..)
            | Self::Mixer(common)
            | Self::Layers(common, ..) => Some(common),
            _ => None,
        }
    }
}

/// Banque lue ; ce qui ne sert pas à jouer un son n'y est pas.
#[derive(Debug, Default)]
pub struct Bank {
    objects: HashMap<u32, Object>,
    /// Objets que l'on n'a pas su lire.
    pub unread: usize,
}

/// Volume d'un point de courbe : le jeu y range `facteur - 1`.
fn factor(value: f32) -> f32 {
    if value > 0.0 {
        1.0 / (1.0 - value.min(0.99))
    } else {
        (1.0 + value).max(0.0)
    }
}

fn decibels(factor: f32) -> f32 {
    20.0 * factor.max(1e-6).log10()
}

fn points(r: &mut Reader, count: usize) -> ReadResult<Points> {
    r.ensure(count, 12, "courbe")?;
    let mut points = Vec::with_capacity(count);
    for _ in 0..count {
        points.push([r.f32()?, r.f32()?]);
        r.u32()?;
    }
    Ok(points)
}

/// Points d'une courbe de volume, en facteurs.
fn factors(points: Points) -> Curve {
    points.into_iter().map(|[x, y]| [x, factor(y)]).collect()
}

fn skip(r: &mut Reader, bytes: usize) -> ReadResult<()> {
    r.ensure(bytes, 1, "bloc")?;
    for _ in 0..bytes {
        r.u8()?;
    }
    Ok(())
}

/// Entier de taille variable : sept bits par octet, les plus forts d'abord.
fn variable(r: &mut Reader) -> ReadResult<usize> {
    let mut value = 0_usize;
    for _ in 0..5 {
        let byte = r.u8()?;
        value = value << 7 | usize::from(byte & 0x7F);
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    r.error("entier trop long")
}

fn ids(r: &mut Reader, count: usize) -> ReadResult<Vec<u32>> {
    r.ensure(count, 4, "numéros")?;
    (0..count).map(|_| r.u32()).collect()
}

fn list(r: &mut Reader) -> ReadResult<Vec<u32>> {
    let count = r.u32()? as usize;
    ids(r, count)
}

/// Réglages fixes, puis leurs écarts au hasard.
fn properties(r: &mut Reader, common: &mut Common) -> ReadResult<()> {
    let count = usize::from(r.u8()?);
    let names: Vec<u8> = (0..count).map(|_| r.u8()).collect::<ReadResult<_>>()?;
    for name in names {
        if name == ATTENUATION {
            common.attenuation = Some(r.u32()?).filter(|id| *id != 0);
            continue;
        }
        if name == LOOP {
            common.endless = r.u32()? == 0;
            continue;
        }
        let value = r.f32()?;
        match name {
            VOLUME | GAIN => common.volume[0] += value,
            PITCH => common.pitch[0] = value,
            DELAY => common.delay[0] = value,
            _ => {}
        }
    }
    let count = usize::from(r.u8()?);
    let names: Vec<u8> = (0..count).map(|_| r.u8()).collect::<ReadResult<_>>()?;
    for name in names {
        let [low, high] = [r.f32()?, r.f32()?];
        let place = match name {
            VOLUME | GAIN => &mut common.volume,
            PITCH => &mut common.pitch,
            DELAY => &mut common.delay,
            _ => continue,
        };
        *place = [place[0] + low, place[1] + high - low];
    }
    Ok(())
}

/// Courbes selon des variables du jeu.
fn variables(r: &mut Reader, common: &mut Common) -> ReadResult<()> {
    for _ in 0..r.u16()? {
        let variable_id = r.u32()?;
        skip(r, 2)?;
        let target = variable(r)?;
        skip(r, 5)?;
        let count = usize::from(r.u16()?);
        let points = points(r, count)?;
        if target != usize::from(VOLUME) {
            continue;
        }
        let curve = factors(points);
        if variable_id == DISTANCE {
            common.far = Some(curve);
        } else {
            common.rest += decibels(client_assets::sounds::at(&curve, 0.0));
        }
    }
    Ok(())
}

fn common(r: &mut Reader) -> ReadResult<Common> {
    let mut found = Common::default();
    r.u8()?;
    let effects = usize::from(r.u8()?);
    if effects > 0 {
        skip(r, 1 + effects * 7)?;
    }
    r.u8()?;
    let metadata = usize::from(r.u8()?);
    skip(r, metadata * 6)?;
    // Greffe d'atténuation, bus de sortie.
    skip(r, 1 + 4)?;
    found.parent = r.u32()?;
    r.u8()?;
    properties(r, &mut found)?;
    let positioning = r.u8()?;
    let (own, in_space) = (positioning & 1 != 0, positioning & 2 != 0);
    if own && in_space {
        r.u8()?;
    }
    if !own {
        found.attenuation = None;
    }
    if own && positioning >> 5 & 3 != 0 {
        skip(r, 5)?;
        let vertices = r.u32()? as usize;
        r.ensure(vertices, 16, "trajet")?;
        skip(r, vertices * 16)?;
        let paths = r.u32()? as usize;
        r.ensure(paths, 20, "trajets")?;
        skip(r, paths * 20)?;
    }
    if r.u8()? & 8 != 0 {
        skip(r, 16)?;
    }
    // Bus de réflexions, puis limites de voix.
    skip(r, 4 + 6)?;
    for _ in 0..variable(r)? {
        variable(r)?;
        skip(r, 2)?;
    }
    for _ in 0..variable(r)? {
        skip(r, 5)?;
        let states = variable(r)?;
        r.ensure(states, 8, "états")?;
        skip(r, states * 8)?;
    }
    variables(r, &mut found)?;
    Ok(found)
}

fn object(kind: u8, r: &mut Reader) -> ReadResult<Option<Object>> {
    Ok(Some(match kind {
        2 => {
            let plugin = r.u32()?;
            r.u8()?;
            let source = r.u32()?;
            skip(r, 5)?;
            if plugin & 0xF == 2 {
                let size = r.u32()? as usize;
                skip(r, size)?;
            }
            Object::Recording(common(r)?, source)
        }
        3 => {
            let action = r.u16()?;
            let target = r.u32()?;
            if action >> 8 != 4 {
                return Ok(None);
            }
            Object::Start(target)
        }
        4 => {
            let count = variable(r)?;
            Object::Event(ids(r, count)?)
        }
        5 => {
            let common = common(r)?;
            let loops = r.u16()?;
            // Écarts du nombre de tours, durées de l'enchaînement.
            skip(r, 4 + 12 + 2)?;
            // Enchaînement 5 : à la cadence voulue.
            let paced = r.u8()? == 5;
            skip(r, 3)?;
            Object::Random(common, list(r)?, loops == 0 && paced)
        }
        6 => {
            let common = common(r)?;
            r.u8()?;
            let (group, default) = (r.u32()?, r.u32()?);
            r.u8()?;
            list(r)?;
            let count = r.u32()? as usize;
            r.ensure(count, 8, "choix")?;
            let cases = (0..count).map(|_| Ok((r.u32()?, list(r)?)));
            Object::Switch(common, group, default, cases.collect::<ReadResult<_>>()?)
        }
        7 => Object::Mixer(common(r)?),
        9 => {
            let common = common(r)?;
            let children = list(r)?;
            let mut blends = HashMap::new();
            for _ in 0..r.u32()? {
                r.u32()?;
                variables(r, &mut Common::default())?;
                let by = r.u32()?;
                r.u8()?;
                for _ in 0..r.u32()? {
                    let child = r.u32()?;
                    let count = r.u32()? as usize;
                    let points = points(r, count)?;
                    if by == DISTANCE {
                        blends.insert(child, points);
                    }
                }
            }
            Object::Layers(common, children, blends)
        }
        14 => {
            r.u8()?;
            if r.u8()? & 1 != 0 {
                skip(r, 20)?;
            }
            // Courbe de chaque grandeur : la première est celle du volume.
            let volume = r.u8()?;
            skip(r, 18)?;
            let mut found = Curve::new();
            for index in 0..r.u8()? {
                r.u8()?;
                let count = usize::from(r.u16()?);
                let points = points(r, count)?;
                if index == volume {
                    found = factors(points);
                }
            }
            Object::Attenuation(found)
        }
        _ => return Ok(None),
    }))
}

impl Bank {
    pub fn read(data: &[u8]) -> Result<Self, String> {
        let mut bank = Self::default();
        let mut rest = data;
        while let Some((head, body)) = rest.split_at_checked(8) {
            let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
            let (body, next) = body.split_at_checked(size).ok_or("bloc coupé")?;
            rest = next;
            let mut r = Reader::new(body);
            match &head[..4] {
                b"BKHD" => {
                    let version = r.u32().map_err(|e| e.to_string())?;
                    if version != VERSION {
                        return Err(format!("banque Wwise {version}, {VERSION} attendue"));
                    }
                }
                b"HIRC" => bank.objects(body).ok_or("objet coupé")?,
                _ => {}
            }
        }
        Ok(bank)
    }

    fn objects(&mut self, body: &[u8]) -> Option<()> {
        let mut rest = body.get(4..)?;
        while !rest.is_empty() {
            let (head, body) = rest.split_at_checked(5)?;
            let size = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
            let (body, next) = body.split_at_checked(size)?;
            rest = next;
            let mut r = Reader::new(body);
            let id = r.u32().ok()?;
            match object(head[0], &mut r) {
                Ok(Some(object)) => {
                    self.objects.insert(id, object);
                }
                Ok(None) => {}
                Err(_) => self.unread += 1,
            }
        }
        Some(())
    }

    /// Ce que joue un événement ; `file` : l'enregistrement d'un numéro.
    ///
    /// Une boucle sans fin n'y est que si `loops`, et n'est jouée qu'une fois.
    pub fn event(
        &self,
        event: u32,
        file: &impl Fn(u32) -> Option<String>,
        loops: bool,
    ) -> Vec<Node> {
        let Some(Object::Event(actions)) = self.objects.get(&event) else {
            return Vec::new();
        };
        let starts = actions.iter().filter_map(|id| match self.objects.get(id)? {
            Object::Start(target) => Some(*target),
            _ => None,
        });
        let nodes = starts.filter_map(|target| {
            let mut node = self.node(target, (file, loops), 0)?;
            // Les étages du dessus : tables de mixage.
            let mut above = self.objects.get(&target)?.common()?;
            for _ in 0..DEEPEST {
                let Some(next) = self.objects.get(&above.parent).and_then(Object::common) else {
                    break;
                };
                above = next;
                for i in 0..2 {
                    node.volume[i] += above.volume[i];
                    node.pitch[i] += above.pitch[i];
                    node.delay[i] += above.delay[i];
                }
                node.volume[0] += above.rest;
                if node.distance.is_none() {
                    node.distance = self.attenuation(above);
                }
            }
            Some(node)
        });
        nodes.collect()
    }

    fn attenuation(&self, common: &Common) -> Option<Curve> {
        match self.objects.get(&common.attenuation?)? {
            Object::Attenuation(curve) if !curve.is_empty() => Some(curve.clone()),
            _ => None,
        }
    }

    fn node(
        &self,
        id: u32,
        (file, loops): (&impl Fn(u32) -> Option<String>, bool),
        depth: usize,
    ) -> Option<Node> {
        if depth > DEEPEST {
            return None;
        }
        let object = self.objects.get(&id)?;
        let common = object.common()?;
        // Un fond continu ne sait pas s'arrêter ici : mieux vaut s'en passer.
        if common.endless && !loops || common.volume[0] + common.rest < SILENT {
            return None;
        }
        let inner = |id: &u32| self.node(*id, (file, loops), depth + 1);
        let all = |ids: &[u32]| ids.iter().filter_map(inner).collect::<Vec<_>>();
        let mut again = false;
        let play = match object {
            Object::Recording(_, source) => Play::File(file(*source)?),
            Object::Random(_, children, paced) => {
                again = *paced;
                let mut takes = all(children);
                takes.truncate(VARIANTS);
                Play::One(takes)
            }
            Object::Layers(_, children, blends) => {
                let blended = children.iter().filter_map(|id| {
                    let mut node = inner(id)?;
                    node.blend = blends.get(id).cloned().or(node.blend);
                    Some(node)
                });
                Play::All(blended.collect())
            }
            Object::Switch(_, group, default, cases) => {
                let case = |wanted: u32| {
                    let (_, children) = cases.iter().find(|(case, _)| *case == wanted)?;
                    let nodes = all(children);
                    (!nodes.is_empty()).then(|| Node::new(Play::All(nodes)))
                };
                if *group == TAIL {
                    let places = PLACES
                        .iter()
                        .filter_map(|name| Some(((*name).to_owned(), case(hash(name))?)));
                    Play::Place(places.collect())
                } else {
                    case(*default)?.play
                }
            }
            _ => return None,
        };
        let empty = match &play {
            Play::File(_) => false,
            Play::One(nodes) | Play::All(nodes) | Play::Rank(nodes) => nodes.is_empty(),
            Play::Place(places) => places.is_empty(),
        };
        if empty {
            return None;
        }
        Some(Node {
            volume: [common.volume[0] + common.rest, common.volume[1]],
            pitch: common.pitch,
            delay: common.delay,
            distance: self.attenuation(common),
            blend: common.far.clone(),
            again,
            play,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Écrit une banque inventée.
    #[derive(Default)]
    struct Writer(Vec<u8>);

    impl Writer {
        fn bytes(&mut self, bytes: &[u8]) -> &mut Self {
            self.0.extend(bytes);
            self
        }

        fn u32(&mut self, value: u32) -> &mut Self {
            self.bytes(&value.to_le_bytes())
        }

        fn f32(&mut self, value: f32) -> &mut Self {
            self.bytes(&value.to_le_bytes())
        }

        fn list(&mut self, ids: &[u32]) -> &mut Self {
            self.u32(ids.len() as u32);
            ids.iter().fold(self, |w, id| w.u32(*id))
        }

        fn common(&mut self, parent: u32, volume: f32, pitch: [f32; 2]) -> &mut Self {
            self.bytes(&[0; 4]).bytes(&[0; 5]).u32(parent).bytes(&[0]);
            self.bytes(&[1, VOLUME]).f32(volume);
            self.bytes(&[1, PITCH]).f32(pitch[0]).f32(pitch[1]);
            // Placement, envois, réflexions, limites, états, variables.
            self.bytes(&[0; 2]).bytes(&[0; 10]).bytes(&[0; 2]);
            self.bytes(&[0; 2])
        }

        fn sound(id: u32, parent: u32, source: u32) -> (u8, u32, Self) {
            let mut w = Self::default();
            w.u32(0x0004_0001).bytes(&[0]).u32(source).bytes(&[0; 5]);
            w.common(parent, 0.0, [0.0; 2]);
            (2, id, w)
        }

        fn random(id: u32, parent: u32, children: &[u32], volume: f32) -> (u8, u32, Self) {
            let mut w = Self::default();
            w.common(parent, volume, [-50.0, 50.0]);
            w.bytes(&[0; 6]).bytes(&[0; 14]).bytes(&[5, 0, 0, 0]);
            w.list(children).bytes(&[0; 2]);
            (5, id, w)
        }
    }

    fn bank(objects: Vec<(u8, u32, Writer)>) -> Vec<u8> {
        let mut body = Writer::default();
        body.u32(objects.len() as u32);
        for (kind, id, object) in objects {
            body.bytes(&[kind]).u32(object.0.len() as u32 + 4).u32(id);
            body.bytes(&object.0);
        }
        let mut file = Writer::default();
        file.bytes(b"BKHD").u32(4).u32(VERSION);
        file.bytes(b"HIRC").u32(body.0.len() as u32).bytes(&body.0);
        file.0
    }

    fn event(targets: &[u32]) -> Vec<(u8, u32, Writer)> {
        let mut objects = Vec::new();
        let actions: Vec<u32> = (0..targets.len() as u32).map(|i| 900 + i).collect();
        let mut w = Writer::default();
        w.bytes(&[actions.len() as u8]);
        actions.iter().for_each(|id| {
            w.u32(*id);
        });
        objects.push((4, 1, w));
        for (action, target) in actions.iter().zip(targets) {
            let mut w = Writer::default();
            w.bytes(&0x0403_u16.to_le_bytes()).u32(*target);
            objects.push((3, *action, w));
        }
        objects
    }

    fn name(source: u32) -> Option<String> {
        (source < 100).then(|| format!("{source}.ogg"))
    }

    #[test]
    fn an_event_plays_its_containers() {
        let mut objects = event(&[10]);
        objects.push(Writer::random(10, 20, &[11, 12, 13], -6.0));
        objects.push(Writer::sound(11, 10, 7));
        objects.push(Writer::sound(12, 10, 8));
        // Enregistrement que le joueur n'a pas.
        objects.push(Writer::sound(13, 10, 100));
        let mut mixer = Writer::default();
        mixer.common(0, 2.0, [0.0; 2]).list(&[10]);
        objects.push((7, 20, mixer));
        let bank = Bank::read(&bank(objects)).unwrap();
        assert_eq!(bank.unread, 0);
        let nodes = bank.event(1, &name, false);
        let [node] = &nodes[..] else {
            panic!("{nodes:?}")
        };
        assert_eq!(node.volume, [-4.0, 0.0]);
        assert_eq!(node.pitch, [-50.0, 100.0]);
        assert!(node.again, "sans fin, à la cadence du tir");
        let Play::One(files) = &node.play else {
            panic!("{node:?}")
        };
        let files: Vec<_> = files.iter().map(|file| &file.play).collect();
        let expected = ["7.ogg", "8.ogg"].map(|file| Play::File(file.to_owned()));
        assert_eq!(files, expected.iter().collect::<Vec<_>>());
    }

    #[test]
    fn an_endless_loop_is_left_out() {
        let mut objects = event(&[10, 11]);
        objects.push(Writer::sound(10, 0, 7));
        let (kind, id, mut looped) = Writer::sound(11, 0, 8);
        // Ses réglages : seulement « sans fin », à la place de son volume.
        let volume = looped.0.windows(2).rposition(|w| w == [1, VOLUME]);
        let volume = volume.expect("un réglage");
        looped.0[volume + 1] = LOOP;
        objects.push((kind, id, looped));
        let nodes = Bank::read(&bank(objects)).unwrap().event(1, &name, false);
        let [only] = &nodes[..] else {
            panic!("{nodes:?}")
        };
        assert_eq!(only.play, Play::File("7.ogg".to_owned()));
    }

    #[test]
    fn a_tail_depends_on_the_place() {
        let mut objects = event(&[10]);
        let mut choice = Writer::default();
        choice.common(0, 0.0, [0.0; 2]).bytes(&[0]).u32(TAIL);
        choice.u32(hash("outdoor")).bytes(&[0]).list(&[11, 12]);
        choice.u32(3).u32(hash("indoor")).list(&[12]);
        choice.u32(hash("outdoor")).list(&[11]);
        // Un lieu dont on ne sait pas le nom.
        choice.u32(77).list(&[12]).u32(0);
        objects.push((6, 10, choice));
        objects.push(Writer::sound(11, 10, 7));
        objects.push(Writer::sound(12, 10, 8));
        let bank = Bank::read(&bank(objects)).unwrap();
        let nodes = bank.event(1, &name, false);
        let Play::Place(places) = &nodes[0].play else {
            panic!("{nodes:?}")
        };
        let names: Vec<_> = places.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["outdoor", "indoor"]);
    }

    #[test]
    fn a_broken_bank_is_refused_and_a_loop_ends() {
        assert!(Bank::read(b"BKHD\x04\0\0\0\x01\0\0\0").is_err());
        assert!(Bank::read(b"HIRC\xff\0\0\0\x01").is_err());
        let mut objects = event(&[10]);
        objects.push(Writer::random(10, 10, &[10], 0.0));
        let bank = Bank::read(&bank(objects)).unwrap();
        assert!(bank.event(1, &name, false).is_empty());
    }

    #[test]
    fn curves_hold_a_factor_minus_one() {
        assert_eq!(factor(-1.0), 0.0);
        assert_eq!(factor(0.0), 1.0);
        assert_eq!(factor(0.5), 2.0);
        assert_eq!(hash("weapon_tail"), 3_526_866_566);
    }
}
