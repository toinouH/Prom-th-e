// SPDX-License-Identifier: MIT
//! Sons d'un héros, retrouvés dans un export de `stu-dump`.
//!
//! Rien n'est reconnu à l'oreille. Le graphe d'une capacité, une animation ou
//! le contact d'un projectile cite un effet ; l'effet cite des sons, et dit qui
//! les entend ; la banque Wwise du son dit ce qu'il joue ([`crate::wwise`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use client_assets::sounds::{FORMAT, Heard, Node, Play, SoundFile};
use serde::Deserialize;
use serde_json::Value;

use crate::fx::{self, Block, Bytes, Effect, follow, number};
use crate::recognize::{Hero, Roles};
use crate::wwise::Bank;

/// Nœuds dont partent les sons d'une capacité. Le retour en arrière est celui
/// de `fx.rs`.
const DASH: &str = "STU_A807207A";
const VOLLEY: &str = "STUStatescriptStateWeaponVolley";
/// Effet qui dure tant que son nœud est actif : le feu d'une arme.
const PLAYING: &str = "STU_691BFA55";
const WAIT: &str = "STUStatescriptStateWait";
const MESSAGE: &str = "STUStatescriptEntryGameMessage";
/// Nœuds traversés avant l'effet d'un bond : des conditions.
const STEPS: usize = 6;
/// Nœuds remontés depuis une salve jusqu'à l'effet du tir.
const CLIMB: usize = 5;

/// Ce que touche un projectile : un corps, ou le décor.
const FLESH: &str = "x8D843DC5";
const WORLD: &str = "xEC5F3249";
/// Ce qui montre un projectile, parmi les composants d'une entité.
const PROJECTILE: &str = "0x2B1A5E8C";
/// Effet d'un projectile à son départ.
const LAUNCH: &str = "m_A18274A3";
/// Contacts d'un pied, à partir du numéro [`FOOT`] de la liste des contacts du
/// jeu ; l'effet d'une animation les cite par ce numéro.
const FOOT: usize = 9;
const FEET: [&str; 10] = [
    "x38992696",
    "x48920FDA",
    "xBDF9DF43",
    "x52DC7FB5",
    "xC4A76CC3",
    "x31D4209B",
    "x75B01AEF",
    "x5D54D312",
    "x9BAEB254",
    "xE5D811C7",
];
/// Matière qui vaut pour toutes celles qui n'ont pas la leur.
const ANY: &str = "000000000001.";

/// Qui entend un son, dans son composant.
const FOR_ME: u8 = 1;
const FOR_AIMED: u8 = 2;
const FOR_OTHERS: u8 = 4;
/// Place de ce drapeau, avant la fin du composant, et de l'attente.
const EARS: usize = 30;
const WAITS: usize = 112;

/// Fichiers à mettre dans le paquet.
#[derive(Debug, Default)]
pub struct Found {
    pub file: SoundFile,
    /// Nom dans le paquet, et fichier de l'export.
    pub recordings: BTreeMap<String, PathBuf>,
    pub problems: Vec<String>,
}

/// Ce que le graphe d'une capacité fait entendre : rôle, puis effets (`.00D`).
type Cues = Vec<(&'static str, String)>;

/// Le jeu compte les bonds enchaînés, et change d'effet à chacun : l'ordre de
/// ceux de `dash` est le leur, et la pause remet le compte à zéro.
#[derive(Debug, Default, PartialEq)]
struct Told {
    cues: Cues,
    pause: Option<f32>,
}

/// Une prise d'un nœud qui mène à un autre : d'où, par quelle prise, et où.
struct Link {
    from: u64,
    plug: String,
    to: u64,
}

struct Graph<'a> {
    known: HashMap<u64, &'a Value>,
    nodes: Vec<(u64, &'a Value)>,
    links: Vec<Link>,
}

impl<'a> Graph<'a> {
    fn new(graph: &'a Value) -> Self {
        let mut known = HashMap::new();
        fx::index(graph, &mut known);
        let nodes = graph["m_nodes"].as_array().map_or(&[][..], Vec::as_slice);
        let nodes: Vec<_> = nodes
            .iter()
            .map(|node| follow(node, &known))
            .filter_map(|node| Some((node["$id"].as_u64()?, node)))
            .collect();
        let mut links = Vec::new();
        for (from, node) in &nodes {
            // Ce qui est vrai passe avant ce qui est faux.
            let mut fields: Vec<_> = node.as_object().into_iter().flatten().collect();
            fields.sort_by_key(|(plug, _)| *plug == "m_falsePlug");
            for (plug, value) in fields {
                // Une prise, ou plusieurs du même nom.
                let value = follow(value, &known);
                let plugs = value
                    .as_array()
                    .map_or(std::slice::from_ref(value), Vec::as_slice);
                let plugs = plugs.iter().map(|plug| follow(plug, &known));
                let ends = plugs.filter_map(|plug| plug["m_links"].as_array());
                for link in ends.flatten().map(|link| follow(link, &known)) {
                    // Un lien mène à une prise, qui appartient à un nœud.
                    for end in link.as_object().into_iter().flat_map(|link| link.values()) {
                        let node = follow(&follow(end, &known)["m_parentNode"], &known);
                        if let Some(to) = node["$id"].as_u64().filter(|to| to != from) {
                            links.push(Link {
                                from: *from,
                                plug: plug.clone(),
                                to,
                            });
                        }
                    }
                }
            }
        }
        Self {
            known,
            nodes,
            links,
        }
    }

    fn kind(&self, id: u64) -> &str {
        let node = self.known.get(&id).map(|node| &node["$type"]);
        node.and_then(|kind| kind.as_str()).unwrap_or_default()
    }

    /// Effets que joue un nœud.
    fn effects(&self, id: u64) -> Vec<String> {
        let fields = self.known.get(&id).and_then(|node| node.as_object());
        let fields = fields.into_iter().flatten();
        fields
            .filter(|(name, _)| *name == "m_effect")
            .filter_map(|(_, value)| fx::effect(value, &self.known))
            .collect()
    }

    fn after<'b>(&'b self, id: u64, plug: Option<&'b str>) -> impl Iterator<Item = u64> + 'b {
        let links = self.links.iter().filter(move |link| link.from == id);
        links
            .filter(move |link| plug.is_none_or(|plug| link.plug == plug))
            .map(|link| link.to)
    }

    /// Effet qui dure pendant une salve : il part de la même prise qu'elle, ou
    /// l'englobe ; le plus proche.
    fn firing(&self, volley: u64) -> Vec<String> {
        let playing = |id: u64| match self.kind(id) {
            PLAYING => self.effects(id),
            _ => Vec::new(),
        };
        let (mut seen, mut level) = (HashSet::from([volley]), vec![volley]);
        for _ in 0..CLIMB {
            let above = self.links.iter().filter(|link| level.contains(&link.to));
            let above: Vec<_> = above.collect();
            let beside = above
                .iter()
                .flat_map(|link| self.after(link.from, Some(&link.plug)));
            let found: Vec<_> = beside
                .chain(above.iter().map(|link| link.from))
                .flat_map(playing)
                .collect();
            if !found.is_empty() {
                return found;
            }
            let next = above.iter().map(|link| link.from);
            level = next.filter(|id| seen.insert(*id)).collect();
        }
        Vec::new()
    }

    /// Effets joués à l'intérieur d'un effet qui dure.
    fn nested(&self) -> Vec<String> {
        let nodes = self.nodes.iter().map(|(id, _)| *id);
        nodes
            .filter(|id| self.kind(*id) == PLAYING)
            .flat_map(|id| self.first(id, "m_subgraphPlug").0)
            .collect()
    }

    /// Premiers effets rencontrés en suivant les liens d'un nœud.
    /// Et, en chemin, une attente fixe, en secondes.
    fn first(&self, start: u64, plug: &str) -> (Vec<String>, Option<f32>) {
        let mut seen = HashSet::from([start]);
        let mut pending: VecDeque<_> = self.after(start, Some(plug)).map(|to| (to, 0)).collect();
        let (mut found, mut pause) = (Vec::new(), None);
        while let Some((id, depth)) = pending.pop_front() {
            if !seen.insert(id) || depth > STEPS {
                continue;
            }
            if self.kind(id) == WAIT {
                let time = follow(&self.known[&id]["m_timeout"], &self.known);
                pause = time["m_value"].as_f64().map(|time| time as f32).or(pause);
                continue;
            }
            let effects = self.effects(id);
            if effects.is_empty() {
                pending.extend(self.after(id, None).map(|to| (to, depth + 1)));
            }
            found.extend(effects);
        }
        (found, pause)
    }
}

fn cues(graph: &Value) -> Told {
    let graph = Graph::new(graph);
    let (mut found, mut pause) = (Cues::new(), None);
    let mut add = |role, effects: Vec<String>| {
        found.extend(effects.into_iter().map(|effect| (role, effect)));
    };
    for (id, _) in &graph.nodes {
        match graph.kind(*id) {
            DASH => {
                let (effects, wait) = graph.first(*id, "m_outPlug");
                pause = wait.or(pause);
                add("dash", effects);
            }
            VOLLEY => add("shot", graph.firing(*id)),
            fx::REWIND => {
                for (role, plug) in [("rewind", "m_onBeginPlug"), ("return", "m_onEndPlug")] {
                    for next in graph.after(*id, Some(plug)) {
                        add(role, graph.effects(next));
                    }
                }
            }
            _ => {}
        }
    }
    // Sans déranger l'ordre dans un même rôle.
    let mut seen = HashSet::new();
    found.retain(|cue| seen.insert(cue.clone()));
    found.sort_by_key(|(role, _)| *role);
    Told { cues: found, pause }
}

/// Un projectile qui se colle : ce qu'il fait entendre en attendant, puis quand
/// un message le fait exploser.
fn projectile(graph: &Value) -> Cues {
    let graph = Graph::new(graph);
    let mut found = Cues::new();
    for link in &graph.links {
        let role = match (graph.kind(link.from), link.plug.as_str()) {
            (WAIT, "m_onBeginPlug") => "stick",
            (MESSAGE, _) => "blast",
            _ => continue,
        };
        let effects = graph.effects(link.to).into_iter();
        found.extend(effects.map(|effect| (role, effect)));
    }
    found.sort();
    found.dedup();
    found
}

/// Entités que cite un graphe : ses projectiles en sont, parfois choisis par
/// une expression.
fn launched(graph: &Value) -> Vec<String> {
    let mut entities = Vec::new();
    fields(graph, "m_entityDef", &mut entities);
    let entities = entities.into_iter().filter_map(Value::as_str);
    let entities: BTreeSet<_> = entities.map(str::to_owned).collect();
    entities.into_iter().collect()
}

/// Cherche toutes les valeurs d'un champ.
fn fields<'a>(value: &'a Value, name: &str, found: &mut Vec<&'a Value>) {
    match value {
        Value::Object(map) => {
            found.extend(map.get(name));
            map.values().for_each(|value| fields(value, name, found));
        }
        Value::Array(items) => items.iter().for_each(|item| fields(item, name, found)),
        _ => {}
    }
}

/// Un son que cite un effet.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Cue {
    sound: u64,
    ears: u8,
    delay: f32,
}

/// Sons d'un effet, et pieds qui se posent.
fn heard(blocks: &[Block], parent: Option<&Block>, sounds: &mut Vec<Cue>, feet: &mut Vec<usize>) {
    for block in blocks {
        match (block.tag.as_str(), parent) {
            ("ECSO", Some(parent)) => {
                let component = Bytes::of(parent);
                let ears = component.0.len().checked_sub(EARS);
                let ears = ears.and_then(|at| component.0.get(at).copied());
                if let Some(sound) = Bytes::of(block).u64(0) {
                    sounds.push(Cue {
                        sound,
                        // Sans drapeau : pour tout le monde.
                        ears: ears.unwrap_or(FOR_ME | FOR_OTHERS),
                        delay: component.f32(WAITS).unwrap_or(0.0).clamp(0.0, 10.0),
                    });
                }
            }
            // Un pied se pose : son point d'attache, puis le contact.
            ("EcCS", _) => feet.extend(Bytes::of(block).u32(16).map(|foot| foot as usize)),
            _ => {}
        }
        heard(&block.blocks, Some(block), sounds, feet);
    }
}

struct Dump<'a> {
    folder: &'a Path,
    banks: HashMap<String, Option<Bank>>,
    recordings: BTreeMap<String, PathBuf>,
    problems: Vec<String>,
    /// Garder les boucles sans fin : ce qui dure s'entend tant qu'il dure.
    loops: bool,
}

impl Dump<'_> {
    fn json(&self, name: &str) -> Option<Value> {
        let text = std::fs::read_to_string(self.folder.join(format!("{name}.json"))).ok()?;
        serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
    }

    fn effect(&self, name: &str) -> (Vec<Cue>, Vec<usize>) {
        let (mut sounds, mut feet) = (Vec::new(), Vec::new());
        let effect = self.json(name).and_then(|v| Effect::deserialize(v).ok());
        if let Some(effect) = effect {
            heard(&effect.blocks, None, &mut sounds, &mut feet);
        }
        (sounds, feet)
    }

    /// Ce que joue un son (`.02C`).
    fn sound(&mut self, id: u64) -> Vec<Node> {
        let name = format!("{}.02C", number(id));
        let Some(sheet) = self.json(&name) else {
            return Vec::new();
        };
        let sheet = &sheet["m_C32C2195"];
        let mut files = HashMap::new();
        for (ids, sources) in [
            ("m_wwiseWEMFileIDs", "m_soundWEMFiles"),
            ("m_wwiseWEMStreamIDs", "m_soundWEMStreams"),
        ] {
            let list = |field| sheet[field].as_array().map_or(&[][..], Vec::as_slice);
            let pairs = list(ids).iter().zip(list(sources));
            files.extend(pairs.filter_map(|(id, file)| {
                Some((u32::try_from(id.as_u64()?).ok()?, file.as_str()?.to_owned()))
            }));
        }
        let (Some(bank), Some(event)) = (
            sheet["m_soundBank"].as_str(),
            sheet["m_wwiseEventIDPlay"]
                .as_u64()
                .and_then(|id| u32::try_from(id).ok()),
        ) else {
            return Vec::new();
        };
        if !self.banks.contains_key(bank) {
            let read = std::fs::read(self.folder.join(format!("{bank}.bnk")));
            let read = read.map_err(|e| e.to_string());
            let read = read
                .and_then(|data| Bank::read(&data))
                .map_err(|e| self.problems.push(format!("{bank} : {e}")));
            self.banks.insert(bank.to_owned(), read.ok());
        }
        let Some(Some(bank)) = self.banks.get(bank) else {
            return Vec::new();
        };
        let folder = self.folder;
        let recording = |id: u32| {
            let name = files.get(&id)?;
            let path = folder.join(format!("{name}.ogg"));
            let (short, _) = name.split_once('.')?;
            path.is_file()
                .then(|| format!("{}.ogg", short.trim_start_matches('0').to_lowercase()))
        };
        let nodes = bank.event(event, &recording, self.loops);
        for name in files.values() {
            if let Some((short, _)) = name.split_once('.') {
                let short = format!("{}.ogg", short.trim_start_matches('0').to_lowercase());
                let path = folder.join(format!("{name}.ogg"));
                self.recordings.insert(short, path);
            }
        }
        nodes
    }

    /// Joue ensemble tous les sons d'effets, pour chacun de ceux qui écoutent.
    fn heard(&mut self, cues: &[Cue]) -> Heard {
        let mut side = |ears: u8| {
            let mut nodes = Vec::new();
            for cue in cues.iter().filter(|cue| cue.ears & ears != 0) {
                let mut played = self.sound(cue.sound);
                played
                    .iter_mut()
                    .for_each(|node| node.delay[0] += cue.delay);
                nodes.extend(played);
            }
            nodes
        };
        let own = side(FOR_ME);
        let others = side(FOR_OTHERS);
        let others = if others.is_empty() {
            side(FOR_AIMED)
        } else {
            others
        };
        Heard {
            own,
            others,
            pause: None,
            every: None,
        }
    }

    /// Effet d'un contact, sur la matière par défaut.
    fn contact(&self, set: &Value, kind: &str) -> Vec<Cue> {
        let kinds = set["m_9210034E"].as_array().into_iter().flatten();
        let mut kinds = kinds.filter(|entry| entry["m_contactType"] == kind);
        let materials = kinds.next().map(|entry| &entry["m_A85E1803"]);
        let materials = materials.and_then(Value::as_array).into_iter().flatten();
        let any = |entry: &&Value| {
            let material = entry["m_material"].as_str();
            material.is_some_and(|material| material.starts_with(ANY))
        };
        let effect = materials
            .filter(any)
            .find_map(|entry| entry["m_1AC55F2D"].as_str());
        effect.map_or_else(Vec::new, |effect| self.effect(effect).0)
    }
}

/// Réunit plusieurs versions d'un même son, d'un nœud qui en choisit une.
fn joined(mut versions: Vec<Heard>, choice: fn(Vec<Node>) -> Play) -> Heard {
    versions.retain(|heard| *heard != Heard::default());
    if versions.len() < 2 {
        return versions.pop().unwrap_or_default();
    }
    let side = |pick: fn(&Heard) -> &Vec<Node>| {
        let versions = versions.iter().map(pick).filter(|nodes| !nodes.is_empty());
        let versions: Vec<_> = versions
            .map(|nodes| Node::new(Play::All(nodes.clone())))
            .collect();
        match versions.is_empty() {
            true => Vec::new(),
            false => vec![Node::new(choice(versions))],
        }
    };
    Heard {
        own: side(|heard| &heard.own),
        others: side(|heard| &heard.others),
        pause: None,
        every: None,
    }
}

/// Une seule, au hasard.
fn either(versions: Vec<Heard>) -> Heard {
    joined(versions, Play::One)
}

/// Chacune son tour.
fn chained(versions: Vec<Heard>, pause: f32) -> Heard {
    Heard {
        pause: Some(pause),
        ..joined(versions, Play::Rank)
    }
}

/// Sons du héros. `hero` : ses animations reconnues.
pub fn read(folder: &Path, hero: &Hero) -> Result<Found, String> {
    let failed = |error: String| format!("{} : {error}", folder.display());
    let mut names = Vec::new();
    for file in std::fs::read_dir(folder).map_err(|e| failed(e.to_string()))? {
        let name = file.map_err(|e| failed(e.to_string()))?.file_name();
        names.extend(
            name.to_str()
                .and_then(|name| name.strip_suffix(".json"))
                .map(str::to_owned),
        );
    }
    names.sort();
    let mut dump = Dump {
        folder,
        banks: HashMap::new(),
        recordings: BTreeMap::new(),
        problems: Vec::new(),
        loops: false,
    };
    let mut sounds: BTreeMap<String, Heard> = BTreeMap::new();

    // Capacités et arme, et les projectiles qu'elles lancent.
    let mut effects: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let (mut thrown, mut contacts) = (BTreeSet::new(), Vec::new());
    let (mut rockets, mut bullets) = (Vec::new(), Vec::new());
    let mut pause = None;
    let visors = crate::abilities::visors();
    let laid = crate::abilities::fields();
    for name in names.iter().filter(|name| name.ends_with(".01B")) {
        let path = folder.join(format!("{name}.json"));
        // Une seule des fiches du jeu cite la capacité : celle du graphe.
        let text = std::fs::read_to_string(&path).map_err(|e| failed(e.to_string()))?;
        // Le geste d'une visière est muet ; l'effet qui la montre ne l'est pas.
        // De même pour un champ de soins : c'est son entité qui s'entend.
        for (role, sheets) in [("throw", &visors), ("field", &laid)] {
            if sheets.iter().any(|sheet| text.contains(sheet)) {
                let found = fx::deep(&path, |graph| Graph::new(graph).nested())?;
                effects.entry(role).or_default().extend(found);
            }
        }
        if ![DASH, VOLLEY, fx::REWIND]
            .iter()
            .any(|kind| text.contains(kind))
        {
            continue;
        }
        let told = fx::deep(&path, cues)?;
        pause = told.pause.or(pause);
        for (role, effect) in told.cues {
            effects.entry(role).or_default().push(effect);
        }
        thrown.extend(fx::deep(&path, launched)?);
    }
    for entity in &thrown {
        let Some(sheet) = dump.json(entity) else {
            continue;
        };
        let mut visuals = Vec::new();
        fields(&sheet, PROJECTILE, &mut visuals);
        if visuals.is_empty() {
            continue;
        }
        let (mut graphs, mut sets) = (Vec::new(), Vec::new());
        let mut sticky = false;
        fields(&sheet, "m_graph", &mut graphs);
        fields(&sheet, "m_contactSet", &mut sets);
        for graph in graphs.into_iter().filter_map(Value::as_str) {
            let path = folder.join(format!("{graph}.json"));
            if path.is_file() {
                for (role, effect) in fx::deep(&path, projectile)? {
                    sticky = true;
                    effects.entry(role).or_default().push(effect);
                }
            }
        }
        let mut sets = sets.into_iter().filter_map(Value::as_str);
        let set = sets.find_map(|set| dump.json(set));
        let mut starts = Vec::new();
        fields(&sheet, LAUNCH, &mut starts);
        let starts = starts.into_iter().filter_map(Value::as_str);
        let starts: Vec<_> = starts.filter_map(|e| e.strip_suffix(".00D")).collect();
        match set {
            // Une roquette fait du bruit en partant ; une balle, non.
            Some(set) if !starts.is_empty() => {
                for effect in starts {
                    effects.entry("launch").or_default().push(effect.to_owned());
                }
                rockets.push(set);
            }
            Some(set) if sticky => contacts.push(set),
            Some(set) => bullets.push(set),
            None => {}
        }
    }
    for (role, effects) in effects {
        dump.loops = role == "field";
        let versions = effects.iter().map(|effect| {
            let (cues, _) = dump.effect(&format!("{effect}.00D"));
            dump.heard(&cues)
        });
        let versions = versions.collect();
        let heard = match pause {
            Some(pause) if role == "dash" => chained(versions, pause),
            _ => either(versions),
        };
        if heard != Heard::default() {
            sounds.insert(role.to_owned(), heard);
        }
    }
    dump.loops = false;
    // Une bombe qui se colle s'entend toucher, en plus de ce qu'elle fait.
    if let Some(stick) = sounds.get_mut("stick") {
        for set in &contacts {
            let touch = dump.heard(&dump.contact(set, WORLD));
            stick.own.extend(touch.own);
            stick.others.extend(touch.others);
        }
    }

    for set in &rockets {
        let cues = dump.contact(set, WORLD);
        let heard = dump.heard(&cues);
        if heard != Heard::default() {
            sounds.entry("explosion".to_owned()).or_insert(heard);
        }
    }

    // Balles, et pieds : ce que touchent les entités du héros. Celles que lance
    // son arme d'abord.
    let mut feet = None;
    for name in names.iter().filter(|name| name.ends_with(".003")) {
        if thrown.contains(name) {
            continue;
        }
        let Some(sheet) = dump.json(name) else {
            continue;
        };
        let mut sets = Vec::new();
        fields(&sheet, "m_contactSet", &mut sets);
        for set in sets.into_iter().filter_map(Value::as_str) {
            let Some(set) = dump.json(set) else { continue };
            if dump.contact(&set, FEET[1]).is_empty() {
                bullets.push(set);
            } else {
                feet.get_or_insert(set);
            }
        }
    }
    for set in &bullets {
        for (role, kind) in [("impact", WORLD), ("hit", FLESH)] {
            let cues = dump.contact(set, kind);
            let heard = dump.heard(&cues);
            if heard != Heard::default() {
                sounds.entry(role.to_owned()).or_insert(heard);
            }
        }
    }

    // Gestes : le héros entend ceux de ses bras, les autres ceux de son corps.
    let of = |roles: &Roles, wanted: &str| {
        let file = roles.get(wanted).map(|(path, _)| path);
        let stem = file.and_then(|path| path.file_stem());
        stem.and_then(|stem| stem.to_str()).map(str::to_owned)
    };
    for (role, clip) in [
        ("reload", "reload"),
        ("step", "run_0"),
        ("sprint", "sprint_0"),
        ("sneak", "crouch_0"),
        ("jump", "leap"),
        ("land", "land"),
        // Sur place, elle ne dit parfois rien.
        ("land", "land_0"),
        ("throw", "ultimate"),
    ] {
        let mut sides = [Vec::new(), Vec::new()]
            .into_iter()
            .zip([&hero.arms, &hero.body]);
        let mut every = None;
        let sides: [_; 2] = std::array::from_fn(|_| {
            let (mut cues, roles) = sides.next().expect("deux côtés");
            let animation = of(roles, clip).and_then(|id| dump.json(&format!("{id}.006")));
            let effect = animation
                .as_ref()
                .and_then(|sheet| sheet["effect"].as_str());
            if let Some(effect) = effect {
                let (found, steps) = dump.effect(effect);
                cues.extend(found);
                let length = animation.as_ref().and_then(|s| s["duration"].as_f64());
                if let (Some(length), 2..) = (length, steps.len()) {
                    every = Some(length as f32 / steps.len() as f32);
                }
                if let (Some(set), Some(step)) = (&feet, steps.first()) {
                    let kind = step.checked_sub(FOOT).and_then(|foot| FEET.get(foot));
                    let kind = kind.copied().unwrap_or_default();
                    cues.extend(dump.contact(set, kind));
                }
            }
            dump.heard(&cues)
        });
        let [arms, body] = sides;
        let heard = Heard {
            own: if arms.own.is_empty() {
                body.own
            } else {
                arms.own
            },
            others: body.others,
            pause: None,
            every,
        };
        if heard != Heard::default() {
            sounds.entry(role.to_owned()).or_insert(heard);
        }
    }

    let used: HashSet<_> = sounds.values().flat_map(Heard::files).collect();
    let recordings = std::mem::take(&mut dump.recordings);
    let recordings = recordings
        .into_iter()
        .filter(|(name, _)| used.contains(name.as_str()));
    let recordings = recordings.collect();
    Ok(Found {
        recordings,
        file: SoundFile {
            format: FORMAT,
            sounds,
        },
        problems: dump.problems,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Une prise qui mène aux nœuds `to`.
    fn plug(to: &[u64]) -> Value {
        let links: Vec<_> = to
            .iter()
            .map(|id| json!({ "m_end": { "m_parentNode": { "$ref": id } } }))
            .collect();
        json!({ "m_links": links })
    }

    fn effect(id: u64, name: &str) -> Value {
        json!({ "$id": id, "$type": "STUStatescriptActionEffect",
                "m_effect": { "m_effect": format!("{name}.00D") } })
    }

    #[test]
    fn a_graph_tells_which_effect_goes_with_what() {
        let graph = json!({ "m_nodes": [
            { "$id": 1, "$type": DASH, "m_outPlug": plug(&[2]), "m_otherPlug": plug(&[9]) },
            // Une condition, puis l'effet ; ce qui le suit n'en est pas.
            { "$id": 2, "$type": "Condition", "m_falsePlug": plug(&[11, 12]), "m_truePlug": plug(&[3]) },
            { "$id": 11, "$type": WAIT, "m_timeout": { "m_value": 2.0 }, "m_onEndPlug": plug(&[9]) },
            effect(12, "0"),
            { "$id": 3, "$type": "STUStatescriptActionEffect", "m_outPlug": plug(&[4]),
              "m_effect": { "m_effect": "A.00D" } },
            effect(4, "B"),
            { "$id": 5, "$type": "Button", "m_downPlug": plug(&[6, 7]), "m_upPlug": plug(&[8]) },
            { "$id": 6, "$type": VOLLEY },
            { "$id": 7, "$type": PLAYING, "m_effect": { "m_effect": "C.00D" } },
            effect(8, "D"),
            effect(9, "E"),
            { "$id": 10, "$type": fx::REWIND, "m_onEndPlug": plug(&[4]) },
            // Une autre arme : l'effet englobe la salve, un peu plus haut.
            { "$id": 13, "$type": PLAYING, "m_subgraphPlug": plug(&[14]),
              "m_effect": { "m_effect": "F.00D" } },
            { "$id": 14, "$type": "State", "m_transitionPlug": plug(&[15]) },
            { "$id": 15, "$type": VOLLEY },
        ] });
        let found = |role: &'static str, effect: &str| (role, effect.to_owned());
        let expected = Told {
            cues: vec![
                found("dash", "A"),
                found("dash", "0"),
                found("return", "B"),
                found("shot", "C"),
                found("shot", "F"),
            ],
            pause: Some(2.0),
        };
        assert_eq!(cues(&graph), expected);
        let mut lasting = effect(1, "A");
        lasting["$type"] = json!(PLAYING);
        lasting["m_subgraphPlug"] = plug(&[2]);
        let visor = json!({ "m_nodes": [
            lasting,
            { "$id": 2, "$type": "Switch", "m_outPlug": plug(&[3]) },
            { "$id": 3, "$type": PLAYING, "m_effect": { "m_effect": "B.00D" } },
        ] });
        assert_eq!(Graph::new(&visor).nested(), ["B"]);
        let bomb = json!({ "m_nodes": [
            { "$id": 1, "$type": WAIT, "m_onBeginPlug": plug(&[2]), "m_onEndPlug": plug(&[4]) },
            effect(2, "A"),
            { "$id": 3, "$type": MESSAGE, "m_outPlug": plug(&[4]) },
            effect(4, "B"),
        ] });
        let expected = [found("blast", "B"), found("stick", "A")];
        assert_eq!(projectile(&bomb), expected);
    }

    #[test]
    fn an_effect_tells_who_hears_and_when() {
        let mut component = vec![0_u8; 128];
        component[WAITS..WAITS + 4].copy_from_slice(&0.25_f32.to_le_bytes());
        component[128 - EARS] = 0x0C;
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02X}")).collect::<String>();
        let mut foot = [0_u8; 32];
        foot[16] = 0x0A;
        let blocks = json!({ "blocks": [
            { "tag": "ECMP", "data": hex(&component),
              "blocks": [{ "tag": "ECSO", "data": hex(&0x0D40_0000_0000_5D75_u64.to_le_bytes()) }] },
            { "tag": "ECMP", "blocks": [{ "tag": "EcCS", "data": hex(&foot) }] },
        ] });
        let effect = Effect::deserialize(blocks).unwrap();
        let (mut sounds, mut feet) = (Vec::new(), Vec::new());
        heard(&effect.blocks, None, &mut sounds, &mut feet);
        let expected = Cue {
            sound: 0x0D40_0000_0000_5D75,
            ears: 0x0C,
            delay: 0.25,
        };
        assert_eq!((sounds, feet), (vec![expected], vec![0x0A]));
        assert_eq!(expected.ears & FOR_ME, 0);
        assert_ne!(expected.ears & FOR_OTHERS, 0);
    }
}
