// SPDX-License-Identifier: MIT
//! `sounds.json` : sons d'un héros, tels que l'importeur les a lus dans le jeu
//! du joueur.
//!
//! Un son n'est pas un fichier mais un petit arbre : des couches jouées
//! ensemble, chacune tirant au hasard parmi ses prises, avec leurs écarts de
//! volume et de hauteur. C'est ainsi que cent tirs de suite ne se ressemblent
//! pas.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Nom du fichier dans le paquet d'un héros.
pub const FILE: &str = "sounds.json";
/// Dossier des enregistrements (Ogg Vorbis) dans le paquet.
pub const FOLDER: &str = "sounds";
pub const FORMAT: u32 = 1;
/// Prises jouées d'un coup, au plus.
pub const MOST: usize = 24;
/// Étages d'un arbre, au plus.
const DEEPEST: usize = 24;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoundFile {
    pub format: u32,
    /// Par rôle : `shot`, `dash`, `step`…
    pub sounds: BTreeMap<String, Heard>,
}

/// Un son selon qui l'entend : le jeu en a un pour celui qui le fait, et un
/// autre pour ceux qui l'entendent venir.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Heard {
    pub own: Vec<Node>,
    pub others: Vec<Node>,
    /// Le jeu compte les fois enchaînées ([`Play::Rank`]), jusqu'à une pause de
    /// tant de secondes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pause: Option<f32>,
    /// Pour un pas : temps d'un pied à l'autre, en secondes, à l'allure de
    /// l'animation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub every: Option<f32>,
}

/// Valeur tirée au hasard entre `0` et `0 + 1`.
pub type Spread = [f32; 2];
/// Points (abscisse, facteur du volume), reliés par des droites.
pub type Curve = Vec<[f32; 2]>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    /// En décibels, ajoutés à ceux des étages du dessus.
    #[serde(default, skip_serializing_if = "none")]
    pub volume: Spread,
    /// En centièmes de demi-ton, de même.
    #[serde(default, skip_serializing_if = "none")]
    pub pitch: Spread,
    /// Attente avant de jouer, en secondes.
    #[serde(default, skip_serializing_if = "none")]
    pub delay: Spread,
    /// Volume selon la distance, en mètres ; remplace celle des étages du
    /// dessus.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distance: Option<Curve>,
    /// Fondu entre deux couches selon la distance : s'ajoute au reste.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend: Option<Curve>,
    /// Rejoué à chaque coup d'une rafale ; sinon, seulement au premier.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub again: bool,
    pub play: Play,
}

fn none(spread: &Spread) -> bool {
    *spread == [0.0; 2]
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Play {
    /// Enregistrement, dans [`FOLDER`].
    File(String),
    /// Un seul, au hasard.
    One(Vec<Node>),
    /// Tous ensemble.
    All(Vec<Node>),
    /// Le premier la première fois, puis le deuxième… ; le dernier ensuite.
    Rank(Vec<Node>),
    /// Selon le lieu ([`Place`]) ; le premier sert aux lieux absents.
    Place(Vec<(String, Node)>),
}

/// Lieux que distingue le jeu pour la queue d'un tir.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Place {
    #[default]
    Outdoor,
    /// Dehors, entre des murs.
    Urban,
    Indoor,
    Tight,
    Large,
    Giant,
    Tunnel,
}

impl Place {
    /// Nom dans le fichier, puis à défaut.
    fn names(self) -> [&'static str; 2] {
        match self {
            Self::Outdoor => ["outdoor", "outdoor"],
            Self::Urban => ["outdoor_urban", "outdoor"],
            Self::Indoor => ["indoor", "indoor"],
            Self::Tight => ["indoor_tight", "indoor"],
            Self::Large => ["indoor_large", "indoor"],
            Self::Giant => ["indoor_giant", "indoor_large"],
            Self::Tunnel => ["indoor_tunnel", "indoor"],
        }
    }
}

/// Une prise à jouer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Take<'a> {
    pub file: &'a str,
    /// Facteur du volume.
    pub gain: f32,
    /// Vitesse de lecture : 2 sonne une octave plus haut.
    pub speed: f32,
    pub delay: f32,
}

/// Où et quand on joue.
#[derive(Clone, Copy, Debug, Default)]
pub struct Moment {
    /// En mètres.
    pub distance: f32,
    pub place: Place,
    /// Coup suivant d'une rafale.
    pub again: bool,
    /// Combien de fois il vient d'être joué.
    pub rank: usize,
}

/// Facteur d'une courbe en `x` ; 1 sans point.
pub fn at(curve: &[[f32; 2]], x: f32) -> f32 {
    let next = curve.partition_point(|point| point[0] <= x);
    match (next.checked_sub(1).map(|i| curve[i]), curve.get(next)) {
        (Some(a), Some(b)) => a[1] + (b[1] - a[1]) * (x - a[0]) / (b[0] - a[0]).max(1e-6),
        (Some(only), None) => only[1],
        (None, Some(first)) => first[1],
        (None, None) => 1.0,
    }
}

impl Heard {
    /// Prises à jouer ; `random` : un nombre au hasard de 0 à 1 exclu.
    pub fn takes(
        &self,
        own: bool,
        moment: Moment,
        random: &mut impl FnMut() -> f32,
    ) -> Vec<Take<'_>> {
        let nodes = match own {
            true if !self.own.is_empty() => &self.own,
            false if self.others.is_empty() => &self.own,
            _ => &self.others,
        };
        let mut takes = Vec::new();
        for node in nodes {
            node.collect(moment, Sum::default(), random, &mut takes);
        }
        takes.truncate(MOST);
        takes
    }

    /// Enregistrements cités.
    pub fn files(&self) -> Vec<&str> {
        let mut files = Vec::new();
        for node in self.own.iter().chain(&self.others) {
            node.files(&mut files);
        }
        files
    }
}

/// Ce que les étages du dessus ont déjà décidé.
#[derive(Clone, Copy, Debug)]
struct Sum {
    volume: f32,
    pitch: f32,
    delay: f32,
    blend: f32,
    far: f32,
    again: bool,
}

impl Default for Sum {
    fn default() -> Self {
        Self {
            volume: 0.0,
            pitch: 0.0,
            delay: 0.0,
            blend: 1.0,
            far: 1.0,
            again: false,
        }
    }
}

impl Node {
    pub fn new(play: Play) -> Self {
        Self {
            volume: [0.0; 2],
            pitch: [0.0; 2],
            delay: [0.0; 2],
            distance: None,
            blend: None,
            again: false,
            play,
        }
    }

    fn collect<'a>(
        &'a self,
        moment: Moment,
        mut sum: Sum,
        random: &mut impl FnMut() -> f32,
        takes: &mut Vec<Take<'a>>,
    ) {
        let mut draw = |[low, more]: Spread| low + more * random();
        sum.volume += draw(self.volume);
        sum.pitch += draw(self.pitch);
        sum.delay += draw(self.delay).max(0.0);
        sum.again |= self.again;
        if let Some(curve) = &self.distance {
            sum.far = at(curve, moment.distance);
        }
        if let Some(curve) = &self.blend {
            sum.blend *= at(curve, moment.distance);
        }
        match &self.play {
            Play::File(file) => {
                let gain = 10_f32.powf(sum.volume / 20.0) * sum.blend * sum.far;
                if gain > 1e-3 && (sum.again || !moment.again) {
                    takes.push(Take {
                        file,
                        gain,
                        speed: 2_f32.powf(sum.pitch / 1200.0),
                        delay: sum.delay,
                    });
                }
            }
            Play::One(nodes) => {
                let index = (random() * nodes.len() as f32) as usize;
                if let Some(node) = nodes.get(index.min(nodes.len().saturating_sub(1))) {
                    node.collect(moment, sum, random, takes);
                }
            }
            Play::Rank(nodes) => {
                let last = nodes.len().saturating_sub(1);
                if let Some(node) = nodes.get(moment.rank.min(last)) {
                    node.collect(moment, sum, random, takes);
                }
            }
            Play::All(nodes) => {
                for node in nodes {
                    node.collect(moment, sum, random, takes);
                }
            }
            Play::Place(places) => {
                let named = |name| places.iter().find(|(place, _)| place == name);
                let found = moment.place.names().into_iter().find_map(named);
                if let Some((_, node)) = found.or(places.first()) {
                    node.collect(moment, sum, random, takes);
                }
            }
        }
    }

    fn children(&self) -> Vec<&Self> {
        match &self.play {
            Play::File(_) => Vec::new(),
            Play::One(nodes) | Play::All(nodes) | Play::Rank(nodes) => nodes.iter().collect(),
            Play::Place(places) => places.iter().map(|(_, node)| node).collect(),
        }
    }

    fn files<'a>(&'a self, files: &mut Vec<&'a str>) {
        if let Play::File(file) = &self.play {
            files.push(file);
        }
        for node in self.children() {
            node.files(files);
        }
    }

    fn check(&self, depth: usize) -> Result<(), String> {
        if depth > DEEPEST {
            return Err("arbre trop profond".to_owned());
        }
        for (what, [low, more], most) in [
            ("volume", self.volume, 100.0),
            ("hauteur", self.pitch, 9600.0),
            ("attente", self.delay, 30.0),
        ] {
            // Refuse aussi ce qui n'est pas un nombre.
            if !(low.abs() <= most && more.abs() <= most) {
                return Err(format!("{what} : {low} + {more}"));
            }
        }
        for curve in [&self.distance, &self.blend].into_iter().flatten() {
            let fine = curve
                .iter()
                .all(|[x, y]| x.is_finite() && (0.0..=16.0).contains(y));
            if !fine || !curve.is_sorted_by(|a, b| a[0] <= b[0]) {
                return Err("courbe refusée".to_owned());
            }
        }
        if let Play::File(file) = &self.play {
            let name = file.strip_suffix(".ogg").unwrap_or_default();
            let fine = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'-';
            if name.is_empty() || !name.bytes().all(fine) {
                return Err(format!("nom d'enregistrement refusé : {file}"));
            }
        }
        self.children()
            .into_iter()
            .try_for_each(|node| node.check(depth + 1))
    }
}

impl SoundFile {
    /// Lit et vérifie un fichier : il vient d'un paquet, pas de nous.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let file: Self = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if file.format != FORMAT {
            return Err(format!("format {}, {FORMAT} attendu", file.format));
        }
        for (role, heard) in &file.sounds {
            if heard
                .pause
                .is_some_and(|pause| !(0.0..=60.0).contains(&pause))
            {
                return Err(format!("{role} : pause refusée"));
            }
            if heard
                .every
                .is_some_and(|every| !(0.05..=5.0).contains(&every))
            {
                return Err(format!("{role} : cadence refusée"));
            }
            for node in heard.own.iter().chain(&heard.others) {
                node.check(0).map_err(|e| format!("{role} : {e}"))?;
            }
        }
        Ok(file)
    }

    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string(self).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> Node {
        Node::new(Play::File(format!("{name}.ogg")))
    }

    /// Une rafale : un premier coup, un claquement à chaque tir, et la queue du
    /// lieu.
    fn shot() -> Heard {
        let mut crack = Node::new(Play::One(vec![file("a"), file("b")]));
        crack.again = true;
        crack.volume = [-6.0, 0.0];
        crack.pitch = [1200.0, 0.0];
        let mut tail = Node::new(Play::Place(vec![
            ("outdoor".to_owned(), file("far")),
            ("indoor".to_owned(), file("room")),
        ]));
        tail.again = true;
        tail.distance = Some(vec![[10.0, 1.0], [30.0, 0.0]]);
        Heard {
            own: vec![file("first"), Node::new(Play::All(vec![crack, tail]))],
            ..Heard::default()
        }
    }

    #[test]
    fn a_burst_repeats_only_what_repeats() {
        let shot = shot();
        let names = |moment| {
            let takes = shot.takes(true, moment, &mut || 0.0);
            takes.iter().map(|take| take.file).collect::<Vec<_>>()
        };
        let mut moment = Moment::default();
        assert_eq!(names(moment), ["first.ogg", "a.ogg", "far.ogg"]);
        moment.again = true;
        moment.place = Place::Tight;
        assert_eq!(names(moment), ["a.ogg", "room.ogg"]);
        moment.distance = 40.0;
        assert_eq!(names(moment), ["a.ogg"]);
    }

    #[test]
    fn a_chain_changes_and_stays_at_its_last() {
        let heard = Heard {
            own: vec![Node::new(Play::Rank(vec![file("a"), file("b")]))],
            pause: Some(2.0),
            ..Heard::default()
        };
        let name = |rank| {
            let moment = Moment {
                rank,
                ..Moment::default()
            };
            heard.takes(true, moment, &mut || 0.0)[0].file
        };
        assert_eq!([0, 1, 7].map(name), ["a.ogg", "b.ogg", "b.ogg"]);
    }

    #[test]
    fn volumes_add_up_and_pitch_changes_the_speed() {
        let shot = shot();
        let takes = shot.takes(false, Moment::default(), &mut || 0.99);
        let crack = takes.iter().find(|take| take.file == "b.ogg").unwrap();
        assert!((crack.gain - 0.501).abs() < 1e-3);
        assert!((crack.speed - 2.0).abs() < 1e-5);
        assert_eq!(at(&[[10.0, 1.0], [30.0, 0.0]], 20.0), 0.5);
        assert_eq!(at(&[[10.0, 1.0], [30.0, 0.0]], 2.0), 1.0);
    }

    #[test]
    fn a_strange_file_is_refused() {
        let read = |node: Node| {
            let heard = Heard {
                own: vec![node],
                ..Heard::default()
            };
            let file = SoundFile {
                format: FORMAT,
                sounds: [("shot".to_owned(), heard)].into(),
            };
            SoundFile::from_json(&file.to_json().unwrap())
        };
        assert!(read(file("fine-1")).is_ok());
        assert!(read(Node::new(Play::File("../a.ogg".to_owned()))).is_err());
        let mut loud = file("loud");
        loud.volume = [500.0, 0.0];
        assert!(read(loud).is_err());
        let mut deep = file("deep");
        for _ in 0..40 {
            deep = Node::new(Play::All(vec![deep]));
        }
        assert!(read(deep).is_err());
    }
}
