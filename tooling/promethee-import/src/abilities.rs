// SPDX-License-Identifier: MIT
//! Capacités d'un héros, reconnues dans un export de `stu-dump`.
//!
//! Le graphe d'une capacité dit ce qu'elle fait (un nœud propre à chaque
//! effet, `data/abilities.toml`) ; sa fiche dit combien : chaque valeur que le
//! jeu affiche au joueur y est une statistique, suivie de son unité dans le
//! texte (`m`, `s`, `%`…). C'est l'unité, et non le libellé, qui donne son sens
//! au nombre : rien à apprendre pour un nouveau héros ni une autre langue.
//!
//! Ce qui n'est pas reconnu sans ambiguïté est signalé, jamais deviné.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use promethee_kits::{
    AbilityEntry, AbilityFile, Button, EffectEntry, FORMAT, Ignored, UltimateEffectEntry,
    UltimateEntry, WeaponEntry,
};
use promethee_sim::mover::Mover;
use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Dash,
    Rewind,
    Projectile,
    Sprint,
    Field,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    buttons: HashMap<String, Button>,
    #[serde(rename = "effect")]
    effects: Vec<Sign>,
    /// Nœuds qui trahissent une capacité ultime.
    #[serde(rename = "ultimate")]
    ultimates: Vec<UltimateSign>,
    #[serde(rename = "loadout", default)]
    loadouts: Vec<Correction>,
    /// Réglage de [`Mover`], et son champ dans la fiche du jeu.
    mover: BTreeMap<String, String>,
}

/// Ce que la file à six contre six change (`data/6v6.toml`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SixVsSix {
    health: Vec<Change>,
    /// Dégâts d'une balle : `statistic` est alors la fiche de l'arme (`.09E`).
    damage: Vec<Change>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    /// Statistique (`.130`), et ce que le jeu en dit.
    statistic: String,
    sheet: f32,
    value: f32,
}

/// Fiche de déplacement d'un personnage.
const MOVER: &str = "\"STUCharacterMoverComponent\"";
/// Fiche de sa vue à la première personne, dans le même fichier.
const FIRST_PERSON: &str = "\"STUFirstPersonComponent\"";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sign {
    node: String,
    effect: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum UltimateKind {
    Bomb,
    Visor,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UltimateSign {
    /// Nœud de son graphe, ou fiche quand aucun ne la distingue.
    #[serde(default)]
    node: Option<String>,
    #[serde(default)]
    id: Option<String>,
    effect: UltimateKind,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Correction {
    id: String,
    effect: Kind,
}

impl Table {
    fn builtin() -> Self {
        toml::from_str(include_str!("../data/abilities.toml")).expect("table livrée")
    }
}

/// Unité d'une valeur affichée.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unit {
    Count,
    Metres,
    MetresPerSecond,
    PerSecond,
    Seconds,
    Degrees,
    Percent,
    Other,
}

/// Valeur affichée par une fiche.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shown {
    unit: Unit,
    value: f32,
    /// Ligne de la fiche.
    row: usize,
    /// Donnée directement par la ligne, sans calcul pour l'affichage.
    plain: bool,
}

/// Emplacements d'un texte (`|Rfn%1$s:N1; m`) : numéro de l'argument (à partir
/// de 1) et unité qui le suit.
fn placeholders(text: &str) -> Vec<(usize, Unit)> {
    let mut found: Vec<(usize, Option<Unit>)> = Vec::new();
    for piece in text.split("|Rfn%").skip(1) {
        let Some((argument, rest)) = piece.split_once("$s:") else {
            continue;
        };
        let (Ok(argument), Some((format, after))) = (argument.parse(), rest.split_once(';')) else {
            continue;
        };
        found.push((argument, unit(format, after)));
    }
    // « 1 - 3 m » : la première borne a l'unité de la seconde.
    let mut next = Unit::Other;
    for (_, unit) in found.iter_mut().rev() {
        next = unit.unwrap_or(next);
        *unit = Some(next);
    }
    let found = found.into_iter();
    found.map(|(at, unit)| (at, unit.unwrap_or(next))).collect()
}

/// Unité d'après le format du nombre et ce qui le suit ; `None` : c'est le
/// début d'un intervalle.
fn unit(format: &str, after: &str) -> Option<Unit> {
    if format.starts_with('P') {
        return Some(Unit::Percent);
    }
    let line = after.lines().next().unwrap_or_default();
    let line = line.split('<').next().unwrap_or_default().trim();
    let (word, more) = line.split_once(' ').unwrap_or((line, ""));
    let more = more.trim();
    Some(match word {
        "-" | "–" => return None,
        "" => Unit::Count,
        _ if word.starts_with('(') => Unit::Count,
        "m" if more.is_empty() || more.starts_with('(') => Unit::Metres,
        // « m par seconde », « m per second »…
        "m" | "m/s" => Unit::MetresPerSecond,
        "par" | "per" if more.starts_with("sec") => Unit::PerSecond,
        "s" => Unit::Seconds,
        "°" => Unit::Degrees,
        _ if word.starts_with("degr") || word.starts_with("deg.") => Unit::Degrees,
        _ if word.starts_with('%') => Unit::Percent,
        _ => Unit::Other,
    })
}

/// Fiches d'un export, par nom de fichier sans `.json`.
struct Dump {
    loadouts: BTreeMap<String, Value>,
    statistics: HashMap<String, f32>,
    /// Pour chaque capacité, les types des nœuds des graphes qui la citent.
    nodes: HashMap<String, BTreeSet<String>>,
    /// De même, les alias des animations que jouent ces graphes.
    aliases: HashMap<String, BTreeSet<u64>>,
    /// Et ces graphes eux-mêmes.
    graphs: HashMap<String, Vec<PathBuf>>,
}

/// Alias des animations (`.014`) de chaque capacité traduite, sous son rôle :
/// `ability1`, `ability2` ou `ultimate`.
pub type Aliases = Vec<(&'static str, BTreeSet<u64>)>;

/// Ce qu'un export dit des capacités d'un héros.
#[derive(Debug)]
pub struct Logic {
    pub file: AbilityFile,
    pub aliases: Aliases,
    /// Graphes de chaque bond et retour.
    pub graphs: Vec<(Button, PathBuf)>,
}

impl Dump {
    fn read(folder: &Path) -> Result<Self, String> {
        let failed = |path: &Path, error: String| format!("{} : {error}", path.display());
        let (mut loadouts, mut statistics) = (BTreeMap::new(), HashMap::new());
        let mut graphs = Vec::new();
        let files = std::fs::read_dir(folder).map_err(|e| failed(folder, e.to_string()))?;
        for file in files {
            let path = file.map_err(|e| failed(folder, e.to_string()))?.path();
            let name = path.file_name().and_then(|name| name.to_str());
            let Some(name) = name.and_then(|name| name.strip_suffix(".json")) else {
                continue;
            };
            let kind = name.rsplit('.').next().unwrap_or_default();
            if !matches!(kind, "09E" | "130" | "01B") {
                continue;
            }
            let text = std::fs::read_to_string(&path).map_err(|e| failed(&path, e.to_string()))?;
            if kind == "01B" {
                graphs.push((path, text));
                continue;
            }
            let text = text.trim_start_matches('\u{feff}');
            let sheet: Value =
                serde_json::from_str(text).map_err(|e| failed(&path, e.to_string()))?;
            if kind == "09E" {
                loadouts.insert(name.to_owned(), sheet);
            } else if let Some(value) = sheet["m_3E5360A1"].as_f64() {
                statistics.insert(name.to_owned(), value as f32);
            }
        }
        if loadouts.is_empty() {
            return Err(failed(
                folder,
                "aucune capacité (.09E) : est-ce bien un export de stu-dump ?".to_owned(),
            ));
        }
        let mut nodes: HashMap<String, BTreeSet<String>> = HashMap::new();
        let mut aliases: HashMap<String, BTreeSet<u64>> = HashMap::new();
        let mut own: HashMap<String, Vec<PathBuf>> = HashMap::new();
        for (path, graph) in &graphs {
            // Un graphe s'emboîte trop profond pour un lecteur JSON ; ses textes
            // entre guillemets suffisent.
            let words: BTreeSet<&str> = graph.split('"').collect();
            let types: Vec<&str> = words
                .iter()
                .copied()
                .filter(|word| word.starts_with("STU"))
                .collect();
            let played: Vec<u64> = words
                .iter()
                .filter_map(|word| u64::from_str_radix(word.strip_suffix(".014")?, 16).ok())
                .collect();
            let cited = words.iter().filter(|word| loadouts.contains_key(**word));
            for id in cited {
                let nodes = nodes.entry((*id).to_owned()).or_default();
                nodes.extend(types.iter().map(|kind| (*kind).to_owned()));
                own.entry((*id).to_owned()).or_default().push(path.clone());
                let aliases = aliases.entry((*id).to_owned()).or_default();
                aliases.extend(&played);
            }
        }
        Ok(Self {
            loadouts,
            statistics,
            nodes,
            aliases,
            graphs: own,
        })
    }

    /// Valeur d'un argument : une statistique, citée directement ou par un
    /// objet qui ne fait que la lire. Un calcul n'a pas de valeur connue.
    fn value(&self, argument: &Value) -> Option<f32> {
        match argument {
            Value::String(id) => self.statistics.get(id).copied(),
            Value::Object(fields) => self.value(fields.get("m_DBF61E9A")?),
            _ => None,
        }
    }

    /// Valeurs que la fiche affiche au joueur.
    fn shown(&self, loadout: &Value) -> Vec<Shown> {
        let mut shown = Vec::new();
        for (row, line) in list(&loadout["m_51A1774F"]).iter().enumerate() {
            let mut add = |text: &Value, arguments: &Value, plain: bool| {
                let arguments = list(arguments);
                for (at, unit) in placeholders(text.as_str().unwrap_or_default()) {
                    let argument = at.checked_sub(1).and_then(|at| arguments.get(at));
                    if let Some(value) = argument.and_then(|a| self.value(a)) {
                        shown.push(Shown {
                            unit,
                            value,
                            row,
                            plain,
                        });
                    }
                }
            };
            add(&line["m_description"], &line["m_0230ACA2"], true);
            // Un affichage soumis à condition (atout choisi…) a une valeur par
            // défaut.
            let display = &line["m_37A4BBD9"];
            let display = display.get("m_A53100D5").unwrap_or(display);
            let text = &display["m_6C54C35C"]["m_displayText"];
            add(text, &display["m_367CCBF5"], false);
        }
        shown
    }
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// Texte d'une fiche (`000000000393.07C Texte`), sans son identifiant.
fn text(value: &Value) -> Option<&str> {
    let (_, text) = value.as_str()?.split_once(' ')?;
    Some(text.trim()).filter(|text| !text.is_empty())
}

/// Valeurs distinctes d'une unité, dans l'ordre de la fiche.
fn of(shown: &[Shown], unit: Unit) -> Vec<f32> {
    let mut values = Vec::new();
    for one in shown.iter().filter(|one| one.unit == unit) {
        if !values.contains(&one.value) {
            values.push(one.value);
        }
    }
    values
}

fn effect(kind: Kind, shown: &[Shown]) -> Result<EffectEntry, String> {
    let only = |unit, what: &str| match of(shown, unit).as_slice() {
        [value] => Ok(*value),
        [] => Err(format!("{what} introuvable dans la fiche")),
        several => Err(format!("{what} ambiguë : {several:?}")),
    };
    Ok(match kind {
        Kind::Dash => EffectEntry::Dash {
            distance: only(Unit::Metres, "distance")?,
        },
        Kind::Rewind => match of(shown, Unit::Seconds).as_slice() {
            // On revient plus vite qu'on n'est parti.
            [a, b] => EffectEntry::Rewind {
                window: a.max(*b),
                duration: a.min(*b),
            },
            other => return Err(format!("deux durées attendues, trouvé {other:?}")),
        },
        Kind::Field => EffectEntry::Field {
            radius: only(Unit::Metres, "rayon")?,
            duration: only(Unit::Seconds, "durée")?,
            heal: only(Unit::PerSecond, "soins")?,
        },
        Kind::Sprint => {
            // Une pénalité est négative.
            let bonus = shown
                .iter()
                .find(|one| one.unit == Unit::Percent && one.value > 0.0)
                .ok_or("vitesse en plus introuvable dans la fiche")?;
            EffectEntry::Sprint { bonus: bonus.value }
        }
        Kind::Projectile => {
            let speed = only(Unit::MetresPerSecond, "vitesse")?;
            let radius = of(shown, Unit::Metres).into_iter().reduce(f32::max);
            // Ligne des dégâts : l'impact est sa valeur brute, l'explosion
            // la première qu'elle affiche.
            let count = |one: &&Shown| one.unit == Unit::Count;
            let impact = shown.iter().filter(count).find(|one| one.plain);
            let impact = impact.ok_or("dégâts introuvables dans la fiche")?;
            let blast = shown
                .iter()
                .filter(count)
                .find(|one| one.row == impact.row && !one.plain)
                .ok_or("dégâts de l'explosion introuvables dans la fiche")?;
            EffectEntry::Projectile {
                speed,
                radius: radius.ok_or("rayon introuvable dans la fiche")?,
                impact: impact.value,
                blast: blast.value,
            }
        }
    })
}

/// Fiches des visées automatiques.
pub fn visors() -> Vec<String> {
    let signs = Table::builtin().ultimates.into_iter();
    let visors = signs.filter(|sign| matches!(sign.effect, UltimateKind::Visor));
    let sheets = visors.filter_map(|sign| sign.id);
    sheets.map(|id| format!("{id}.09E")).collect()
}

/// Fiches des champs de soins.
pub fn fields() -> Vec<String> {
    let known = Table::builtin().loadouts.into_iter();
    let fields = known.filter(|known| known.effect == Kind::Field);
    fields.map(|known| format!("{}.09E", known.id)).collect()
}

/// Export d'un robot : des animations (`.021`), mais aucune capacité (`.09E`).
pub fn is_robot(folder: &Path) -> bool {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let names: Vec<_> = files.map(|file| file.file_name()).collect();
    let any = |end: &str| {
        let mut names = names.iter().filter_map(|name| name.to_str());
        names.any(|name| name.ends_with(end))
    };
    any(".021.json") && !any(".09E.json")
}

/// Lit l'export `folder` et traduit ce qui est reconnu.
pub fn read(folder: &Path) -> Result<Logic, String> {
    let table = Table::builtin();
    let dump = Dump::read(folder)?;
    let mut file = AbilityFile {
        format: FORMAT,
        abilities: Vec::new(),
        ultimate: None,
        health: None,
        weapon: None,
        mover: mover(folder, &table.mover)?,
        ignored: Vec::new(),
    };
    let (mut aliases, mut graphs) = (Aliases::new(), Vec::new());
    for (id, loadout) in &dump.loadouts {
        let ultimate = match loadout["m_category"].as_str() {
            Some("Ability") => false,
            Some("UltimateAbility") => true,
            Some("HeroStats") => {
                let health = dump.value(&loadout["m_6994A2CF"]);
                file.health = health.or(file.health);
                if let (Some(sheet), Some(id)) = (health, loadout["m_6994A2CF"].as_str()) {
                    match changed(&SixVsSix::builtin().health, id, sheet) {
                        Ok(value) => file.health = Some(value),
                        Err(reason) => file.ignored.push(Ignored {
                            name: "Points de vie à six contre six".to_owned(),
                            reason,
                        }),
                    }
                }
                continue;
            }
            Some("Weapon") => {
                if file.weapon.is_none()
                    && let Some(mut entry) = weapon(&dump, loadout)
                {
                    let graphs = dump.graphs.get(id).map_or(&[][..], Vec::as_slice);
                    if let Some(sheet) = damage(graphs) {
                        let value = changed(&SixVsSix::builtin().damage, id, sheet);
                        entry.damage = Some(value.unwrap_or_else(|reason| {
                            file.ignored.push(Ignored {
                                name: "Dégâts à six contre six".to_owned(),
                                reason,
                            });
                            sheet
                        }));
                    }
                    file.weapon = Some(entry);
                }
                continue;
            }
            // Rôles.
            _ => continue,
        };
        let name = text(&loadout["m_name"]).unwrap_or(id).to_owned();
        if ultimate {
            match unleash(&table, &dump, id, loadout) {
                Ok((cost, effect)) => {
                    file.ultimate = Some(UltimateEntry { name, cost, effect });
                    aliases.extend(dump.aliases.get(id).map(|all| ("ultimate", all.clone())));
                }
                Err(reason) => file.ignored.push(Ignored { name, reason }),
            }
            continue;
        }
        match translate(&table, &dump, id, loadout) {
            Ok((button, charges, cooldown, effect)) => {
                // La course a déjà ses animations, le projectile aussi.
                let own = matches!(
                    effect,
                    EffectEntry::Dash { .. }
                        | EffectEntry::Rewind { .. }
                        | EffectEntry::Field { .. }
                );
                if let Some(played) = dump.aliases.get(id).filter(|_| own) {
                    let role = if button == Button::Ability1 {
                        "ability1"
                    } else {
                        "ability2"
                    };
                    aliases.push((role, played.clone()));
                    let own = dump.graphs.get(id).into_iter().flatten();
                    graphs.extend(own.map(|path| (button, path.clone())));
                }
                file.abilities.push(AbilityEntry {
                    name,
                    button,
                    charges,
                    cooldown,
                    effect,
                });
            }
            Err(reason) => file.ignored.push(Ignored { name, reason }),
        }
    }
    Ok(Logic {
        file,
        aliases,
        graphs,
    })
}

impl SixVsSix {
    fn builtin() -> Self {
        toml::from_str(include_str!("../data/6v6.toml")).expect("table livrée")
    }
}

/// Valeur à six contre six, d'après celle du jeu installé.
fn changed(table: &[Change], id: &str, sheet: f32) -> Result<f32, String> {
    let own = id.split('.').next();
    let change = table.iter().find(|c| Some(&*c.statistic) == own);
    match change {
        Some(change) if change.sheet == sheet => Ok(change.value),
        Some(change) => Err(format!(
            "la fiche dit {sheet}, la table attendait {} : data/6v6.toml est à revoir",
            change.sheet
        )),
        None => Ok(sheet),
    }
}

/// Dégâts d'une balle, s'ils sont écrits tels quels dans les graphes de l'arme
/// et partout les mêmes. Une variable (le fusil de Soldat 76) n'est pas devinée.
fn damage(graphs: &[PathBuf]) -> Option<f32> {
    let mut found = None;
    for path in graphs {
        let graph = std::fs::read_to_string(path).ok()?;
        for hit in graph.split("\"m_modifyHealth\": {").skip(1) {
            let (_, amount) = hit.split_once("\"m_amount\": {")?;
            let amount = amount.split('}').next()?;
            let value = amount.split_once("\"m_value\":")?.1;
            let value: f32 = value.split([',', '\n']).next()?.trim().parse().ok()?;
            if value <= 0.0 || found.is_some_and(|known| known != value) {
                return None;
            }
            found = Some(value);
        }
    }
    found
}

/// Ce que dit la fiche d'une arme ; rien s'il en manque.
fn weapon(dump: &Dump, loadout: &Value) -> Option<WeaponEntry> {
    let magazine = dump.value(&loadout["m_5D621D4D"])?;
    // Rayon du projectile à part : l'atténuation est le seul intervalle.
    let shown = dump.shown(loadout);
    let [near, far] = of(&shown, Unit::Metres)
        .into_iter()
        .filter(|metres| *metres >= 1.0)
        .collect::<Vec<_>>()[..]
    else {
        return None;
    };
    Some(WeaponEntry {
        reload: dump.value(&loadout["m_8D4E0678"])?,
        magazine: (1.0..=250.0)
            .contains(&magazine)
            .then_some(magazine as u8)?,
        falloff: [near.min(far), near.max(far)],
        damage: None,
    })
}

/// Fiche de déplacement du héros ; vide si l'export n'en a pas exactement une.
/// Une valeur hors de ses bornes est laissée de côté.
fn mover(
    folder: &Path,
    fields: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, f32>, String> {
    let mut found = Vec::new();
    for file in std::fs::read_dir(folder).map_err(|e| e.to_string())? {
        let path = file.map_err(|e| e.to_string())?.path();
        let name = path.file_name().and_then(|name| name.to_str());
        if !name.is_some_and(|name| name.ends_with(".003.json")) {
            continue;
        }
        let text = std::fs::read_to_string(&path);
        let text = text.map_err(|e| format!("{} : {e}", path.display()))?;
        let Some((_, sheet)) = text.split_once(MOVER) else {
            continue;
        };
        // Que des nombres : la fiche s'arrête à sa première accolade.
        let sheet = sheet.split('}').next().unwrap_or_default();
        // Celle de la vue en contient d'autres : on y cherche plus loin.
        let view = text.split_once(FIRST_PERSON).map_or("", |(_, view)| view);
        let read = |(name, field): (&String, &String)| {
            let key = format!("\"{field}\":");
            let (_, value) = sheet.split_once(&key).or_else(|| view.split_once(&key))?;
            let value: f32 = value.split([',', '\n']).next()?.trim().parse().ok()?;
            let (_, low, high) = Mover::FIELDS.iter().find(|(known, ..)| known == name)?;
            (*low..=*high)
                .contains(&value)
                .then(|| (name.clone(), value))
        };
        found.push(fields.iter().filter_map(read).collect());
    }
    Ok(if found.len() == 1 {
        found.remove(0)
    } else {
        BTreeMap::new()
    })
}

/// Coût et effet d'une capacité ultime.
fn unleash(
    table: &Table,
    dump: &Dump,
    id: &str,
    loadout: &Value,
) -> Result<(f32, UltimateEffectEntry), String> {
    let nodes = dump.nodes.get(id).ok_or("aucun graphe ne la cite")?;
    let own = id.split('.').next();
    let mut signs = table.ultimates.iter();
    let sign = signs.find(|sign| match (&sign.id, &sign.node) {
        (Some(id), _) => own == Some(id),
        (None, node) => node.as_ref().is_some_and(|node| nodes.contains(node)),
    });
    let kind = sign
        .ok_or("effet inconnu : aucun nœud reconnu dans son graphe")?
        .effect;
    let cost = list(&loadout["m_33E28024"]["m_367CCBF5"]).first();
    let cost = cost.and_then(|cost| dump.value(cost));
    let cost = cost.ok_or("charge à réunir introuvable dans la fiche")?;
    let shown = dump.shown(loadout);
    let only = |unit, what: &str| match of(&shown, unit).as_slice() {
        [value] => Ok(*value),
        other => Err(format!("{what} : une valeur attendue, trouvé {other:?}")),
    };
    let effect = match kind {
        UltimateKind::Bomb => {
            let [near, far] = of(&shown, Unit::Metres)[..] else {
                return Err("deux rayons attendus dans la fiche".to_owned());
            };
            // Première ligne de dégâts : ceux de l'explosion, et ceux, plus
            // faibles, à la cible où la bombe se colle.
            let count = |one: &&Shown| one.unit == Unit::Count;
            let first = shown.iter().find(count);
            let first = first.ok_or("dégâts introuvables dans la fiche")?.row;
            let damage = shown.iter().filter(count).filter(|one| one.row == first);
            let damage: Vec<f32> = damage.map(|one| one.value).collect();
            let [a, b] = damage[..] else {
                return Err(format!("deux dégâts attendus, trouvé {damage:?}"));
            };
            UltimateEffectEntry::Bomb {
                speed: only(Unit::MetresPerSecond, "vitesse")?,
                radii: [near.min(far), near.max(far)],
                fuse: only(Unit::Seconds, "délai")?,
                stick: a.min(b),
                blast: a.max(b),
            }
        }
        UltimateKind::Visor => {
            // On recharge bien plus vite que la visée ne dure.
            let [a, b] = of(&shown, Unit::Seconds)[..] else {
                return Err("durée et rechargement attendus dans la fiche".to_owned());
            };
            UltimateEffectEntry::Visor {
                duration: a.max(b),
                reload: a.min(b),
                angle: only(Unit::Degrees, "angle")?,
            }
        }
    };
    Ok((cost, effect))
}

fn translate(
    table: &Table,
    dump: &Dump,
    id: &str,
    loadout: &Value,
) -> Result<(Button, u8, f32, EffectEntry), String> {
    let guid = |value: &Value| {
        let id = value.as_str().and_then(|id| id.split('.').next());
        id.unwrap_or_default().to_owned()
    };
    let button = guid(&loadout["m_logicalButton"]);
    let button = table.buttons.get(&button).copied();
    let button = button.ok_or("touche inconnue")?;
    let own = id.split('.').next();
    let corrected = table.loadouts.iter().find(|c| Some(c.id.as_str()) == own);
    let nodes = dump.nodes.get(id);
    let sign = || {
        let sign = |sign: &&Sign| nodes.is_some_and(|nodes| nodes.contains(&sign.node));
        table.effects.iter().find(sign).map(|sign| sign.effect)
    };
    let kind = corrected.map(|c| c.effect).or_else(sign);
    let kind = kind.ok_or(if nodes.is_some() {
        "effet inconnu : aucun nœud reconnu dans son graphe"
    } else {
        "aucun graphe ne la cite"
    })?;
    let shown = dump.shown(loadout);
    if shown.is_empty() {
        return Err("aucune valeur lisible : refaites l'export avec le stu-dump actuel".to_owned());
    }
    let effect = effect(kind, &shown)?;
    let charges = match (kind, of(&shown, Unit::Count).as_slice()) {
        (Kind::Dash | Kind::Rewind, [charges]) if (1.0..=10.0).contains(charges) => *charges as u8,
        (Kind::Dash | Kind::Rewind, [_, ..]) => return Err("nombre de charges ambigu".to_owned()),
        _ => 1,
    };
    let cooldown = dump.value(&loadout["m_13EF906E"]);
    let cooldown = cooldown.ok_or("temps de recharge introuvable")?;
    Ok((button, charges, cooldown, effect))
}

/// Une ligne par capacité, pour le journal de l'importeur.
pub fn report(file: &AbilityFile) -> Vec<String> {
    let translated = file.abilities.iter().map(|a| {
        let charges = if a.charges > 1 {
            format!("{} charges, ", a.charges)
        } else {
            String::new()
        };
        let (name, cooldown) = (&a.name, a.cooldown);
        format!("{name} : {:?}, {charges}recharge {cooldown} s", a.effect)
    });
    let health = file.health.map(|health| format!("{health} points de vie"));
    let weapon = file.weapon.map(|weapon| format!("arme : {weapon:?}"));
    let ultimate = file.ultimate.iter();
    let ultimate = ultimate.map(|u| format!("{} : {:?}, {} points", u.name, u.effect, u.cost));
    let ignored = file.ignored.iter();
    let ignored = ignored.map(|i| format!("{} : pas traduite, {}", i.name, i.reason));
    let speed = file.mover.get("run_forward");
    let mover = speed.map(|speed| {
        let count = file.mover.len();
        format!("fiche de déplacement : {count} réglages, {speed} m/s")
    });
    mover
        .into_iter()
        .chain(translated)
        .chain(health)
        .chain(weapon)
        .chain(ultimate)
        .chain(ignored)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Une seule fiche de déplacement : ses réglages ; aucune, ou deux : rien.
    #[test]
    fn bullet_damage_is_read_only_when_the_graph_says_it_plainly() {
        let path = std::env::temp_dir().join(format!("degats-{}.01B.json", std::process::id()));
        let graph = |amounts: &[Value]| {
            let hits = amounts.iter().map(|amount| {
                json!({ "m_modifyHealth": { "m_knockbackRings": [{ "m_value": 100 }], "m_amount": amount } })
            });
            let text = serde_json::to_string_pretty(&json!(hits.collect::<Vec<_>>())).unwrap();
            std::fs::write(&path, text).unwrap();
            damage(std::slice::from_ref(&path))
        };
        let plain = |value: f32| json!({ "$type": "STUConfigVarFloat", "m_value": value });
        let variable = json!({ "$type": "STUConfigVarDynamic", "m_identifier": 476 });
        let found = [
            graph(&[plain(6.0)]),
            graph(&[plain(6.0), plain(6.0)]),
            graph(&[plain(6.0), plain(7.0)]),
            graph(&[plain(6.0), variable]),
            graph(&[]),
        ];
        std::fs::remove_file(&path).unwrap();
        assert_eq!(found, [Some(6.0), Some(6.0), None, None, None]);
        let table = SixVsSix::builtin();
        assert_eq!(changed(&table.damage, "000000000004.09E", 6.0), Ok(5.5));
        assert!(changed(&table.damage, "000000000004.09E", 7.0).is_err());
        assert_eq!(changed(&table.damage, "0000000000FF.09E", 7.0), Ok(7.0));
    }

    #[test]
    fn a_hero_has_only_one_movement_sheet() {
        let folder = std::env::temp_dir().join(format!("fiche-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let fields = Table::builtin().mover;
        // Chaque réglage du jeu est lu, et existe chez nous.
        assert_eq!(fields.len(), Mover::FIELDS.len());
        let sheet = |name: &str, value: &Value| {
            let text = serde_json::to_string_pretty(value).unwrap();
            std::fs::write(folder.join(name), text).unwrap();
        };
        assert_eq!(mover(&folder, &fields), Ok(BTreeMap::new()));
        let own = json!({ "0x1": { "$type": "STUCharacterMoverComponent",
            fields["run_forward"].as_str(): 6, fields["jump"].as_str(): -1 },
            "0x2": { fields["slope"].as_str(): 30 },
            "0x3": { "$type": "STUFirstPersonComponent", "autre": { "a": 1 },
                fields["eyes"].as_str(): 1.25 } });
        sheet("1.003.json", &own);
        sheet("2.003.json", &json!({ "$type": "Autre" }));
        let found = BTreeMap::from([("eyes".to_owned(), 1.25), ("run_forward".to_owned(), 6.0)]);
        assert_eq!(mover(&folder, &fields), Ok(found));
        sheet("3.003.json", &own);
        assert_eq!(mover(&folder, &fields), Ok(BTreeMap::new()));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn units_come_from_what_follows_the_number() {
        assert_eq!(placeholders("|Rfn%1$s:N1; m"), [(1, Unit::Metres)]);
        assert_eq!(placeholders("|Rfn%1$s:N0;"), [(1, Unit::Count)]);
        assert_eq!(
            placeholders("|Rfn%1$s:N0; s avant Rappel"),
            [(1, Unit::Seconds)]
        );
        assert_eq!(
            placeholders("|Rfn%1$s:N0; - |Rfn%2$s:N0; m"),
            [(1, Unit::Metres), (2, Unit::Metres)]
        );
        assert_eq!(
            placeholders("Taille : |Rfn%1$s:N2; m\nVitesse : |Rfn%2$s:N0; m par seconde"),
            [(1, Unit::Metres), (2, Unit::MetresPerSecond)]
        );
        assert_eq!(
            placeholders("|Rfn%2$s:N0; - |Rfn%3$s:N0; (zone)\n+|Rfn%1$s:P0;"),
            [(2, Unit::Count), (3, Unit::Count), (1, Unit::Percent)]
        );
        assert_eq!(
            placeholders("|Rfn%1$s:N0; par seconde"),
            [(1, Unit::PerSecond)]
        );
        assert_eq!(placeholders("|Rfn%x$s:N0; |Rfn%1"), []);
    }

    /// Export inventé : mêmes champs, autres nombres et autres textes.
    fn export(name: &str, sheets: &[(&str, Value)]) -> Result<AbilityFile, String> {
        let folder = std::env::temp_dir().join(format!("abilities-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for (file, sheet) in sheets {
            // Comme stu-dump : un indicateur d'ordre des octets en tête.
            let text = format!("\u{feff}{sheet}");
            std::fs::write(folder.join(format!("{file}.json")), text).unwrap();
        }
        let read = read(&folder);
        std::fs::remove_dir_all(&folder).unwrap();
        read.map(|logic| logic.file)
    }

    fn statistic(value: f32) -> Value {
        json!({ "$type": "STU_A0E5F3ED", "m_3E5360A1": value })
    }

    fn display(text: &str, arguments: &[Value]) -> Value {
        json!({ "m_367CCBF5": arguments,
                "m_6C54C35C": { "m_displayText": format!("0A.07C {text}") } })
    }

    fn graph(loadout: &str, node: &str) -> Value {
        json!({ "$type": "STUStatescriptGraph",
                "m_nodes": [{ "$type": node }, { "$type": "STU_545AB3B8",
                "m_loadout": { "m_loadout": loadout } }] })
    }

    #[test]
    fn a_dash_and_a_rewind_are_recognised() {
        let read = |stat: &str| json!({ "m_DBF61E9A": { "m_DBF61E9A": stat } });
        let file = export(
            "duo",
            &[
                (
                    "A1.09E",
                    json!({ "m_name": "01.07C Hop", "m_category": "Ability",
                        "m_logicalButton": "000000000078.096", "m_13EF906E": "C1.130",
                        "m_51A1774F": [
                            { "m_description": "02.07C |Rfn%1$s:N1; m", "m_0230ACA2": ["C2.130"] },
                            { "m_description": "03.07C |Rfn%1$s:N0;", "m_0230ACA2": ["C3.130"],
                              "m_37A4BBD9": display("|Rfn%1$s:N0;", &[read("C3.130")]) } ] }),
                ),
                (
                    "A2.09E",
                    json!({ "m_name": "04.07C Back", "m_category": "Ability",
                        "m_logicalButton": "000000000079.096", "m_13EF906E": "C4.130",
                        "m_51A1774F": [
                            { "m_37A4BBD9": display("|Rfn%1$s:N1; s", &[read("C5.130")]) },
                            { "m_description": "05.07C |Rfn%1$s:N0; s ago", "m_0230ACA2": ["C1.130"] } ] }),
                ),
                (
                    "A3.09E",
                    json!({ "m_name": "06.07C Boom", "m_category": "UltimateAbility" }),
                ),
                (
                    "A4.09E",
                    json!({ "m_name": "07.07C Pistol", "m_category": "Weapon" }),
                ),
                ("B1.01B", graph("A1.09E", "STU_A807207A")),
                ("B2.01B", graph("A2.09E", "STU_41B3FC2B")),
                ("C1.130", statistic(4.0)),
                ("C2.130", statistic(6.5)),
                ("C3.130", statistic(2.0)),
                ("C4.130", statistic(10.0)),
                ("C5.130", statistic(0.5)),
            ],
        )
        .unwrap();
        let [hop, back] = file.abilities.as_slice() else {
            panic!("{file:?}");
        };
        assert_eq!((hop.name.as_str(), hop.button), ("Hop", Button::Ability1));
        assert_eq!((hop.charges, hop.cooldown), (2, 4.0));
        assert_eq!(hop.effect, EffectEntry::Dash { distance: 6.5 });
        assert_eq!((back.charges, back.cooldown), (1, 10.0));
        let rewind = EffectEntry::Rewind {
            window: 4.0,
            duration: 0.5,
        };
        assert_eq!(back.effect, rewind);
        assert_eq!(file.ignored.len(), 1);
        assert_eq!(report(&file).len(), 3);
    }

    /// Un effet inconnu ou une valeur en double : signalés, pas devinés.
    #[test]
    fn doubts_are_reported() {
        let loadout = |rows: Value| {
            json!({ "m_name": "01.07C X", "m_category": "Ability", "m_13EF906E": "C1.130",
                    "m_logicalButton": "000000000078.096", "m_51A1774F": rows })
        };
        let row = json!({ "m_description": "02.07C |Rfn%1$s:N1; m", "m_0230ACA2": ["C1.130"] });
        let other = json!({ "m_description": "02.07C |Rfn%1$s:N1; m", "m_0230ACA2": ["C2.130"] });
        for (name, rows, node, reason) in [
            (
                "noeud",
                json!([row]),
                "STUStatescriptState",
                "effet inconnu",
            ),
            ("double", json!([row, other]), "STU_A807207A", "ambiguë"),
            ("vide", json!([]), "STU_A807207A", "aucune valeur"),
        ] {
            let file = export(
                name,
                &[
                    ("A1.09E", loadout(rows)),
                    ("B1.01B", graph("A1.09E", node)),
                    ("C1.130", statistic(4.0)),
                    ("C2.130", statistic(5.0)),
                ],
            )
            .unwrap();
            assert!(file.abilities.is_empty());
            assert!(file.ignored[0].reason.contains(reason), "{file:?}");
        }
        assert!(export("rien", &[("C1.130", statistic(1.0))]).is_err());
    }

    /// Bombe inventée : ses deux dégâts, ses rayons et son délai se lisent à
    /// leur unité ; sans délai affiché, ce n'est pas une bombe connue.
    #[test]
    fn an_ultimate_bomb_is_recognised() {
        let read = |stat: &str| json!({ "m_DBF61E9A": { "m_DBF61E9A": stat } });
        let sheets = |delay: &str| {
            let text = "|Rfn%2$s:N0; (area)\n|Rfn%1$s:N0; (stuck)";
            let hurt = display(text, &[read("C1.130"), read("C2.130")]);
            [
                (
                    "A1.09E",
                    json!({ "m_name": "01.07C Boom", "m_category": "UltimateAbility",
                        "m_33E28024": { "m_367CCBF5": [read("C3.130")] },
                        "m_51A1774F": [
                            { "m_37A4BBD9": hurt },
                            { "m_description": "02.07C |Rfn%1$s:N0; - |Rfn%2$s:N0; m",
                              "m_0230ACA2": ["C1.130", "C4.130"] },
                            { "m_37A4BBD9": display(delay, &[read("C5.130")]) },
                            { "m_37A4BBD9": display("|Rfn%1$s:N0; m/s", &[read("C6.130")]) } ] }),
                ),
                (
                    "B1.01B",
                    graph("A1.09E", "STUStatescriptWeaponProjectileExplosionRing"),
                ),
                ("C1.130", statistic(3.0)),
                ("C2.130", statistic(200.0)),
                ("C3.130", statistic(900.0)),
                ("C4.130", statistic(6.0)),
                ("C5.130", statistic(2.0)),
                ("C6.130", statistic(12.0)),
            ]
        };
        let file = export("bombe", &sheets("|Rfn%1$s:N0; s")).unwrap();
        let boom = file.ultimate.unwrap();
        assert_eq!((boom.name.as_str(), boom.cost), ("Boom", 900.0));
        let expected = UltimateEffectEntry::Bomb {
            speed: 12.0,
            radii: [3.0, 6.0],
            fuse: 2.0,
            stick: 3.0,
            blast: 200.0,
        };
        assert_eq!(boom.effect, expected);
        let file = export("sans-delai", &sheets("|Rfn%1$s:N0; pas")).unwrap();
        assert!(file.ultimate.is_none() && file.ignored.len() == 1);
    }

    /// Visière inventée : la ligne de la durée sert aussi de valeur de secours
    /// aux deux autres.
    #[test]
    fn an_ultimate_visor_is_recognised() {
        let read = |stat: &str| json!({ "m_DBF61E9A": { "m_DBF61E9A": stat } });
        let row = |shown: Value| {
            json!({ "m_description": "02.07C |Rfn%1$s:N0; s", "m_0230ACA2": ["C1.130"],
                "m_37A4BBD9": shown })
        };
        let sheet = json!({ "m_name": "01.07C Eyes", "m_category": "UltimateAbility",
            "m_33E28024": { "m_367CCBF5": [read("C4.130")] },
            "m_51A1774F": [
                row(Value::Null),
                row(display("|Rfn%1$s:N1; s", &[read("C2.130")])),
                row(display("|Rfn%1$s:N0; degrés", &[read("C3.130")])),
            ] });
        let files = [
            ("000000000091.09E", sheet),
            (
                "B1.01B",
                graph("000000000091.09E", "STUStatescriptStateWait"),
            ),
            ("C1.130", statistic(4.0)),
            ("C2.130", statistic(0.25)),
            ("C3.130", statistic(30.0)),
            ("C4.130", statistic(800.0)),
        ];
        let found = export("visiere", &files).unwrap().ultimate.unwrap();
        assert_eq!((found.name.as_str(), found.cost), ("Eyes", 800.0));
        let expected = UltimateEffectEntry::Visor {
            duration: 4.0,
            reload: 0.25,
            angle: 30.0,
        };
        assert_eq!(found.effect, expected);
    }
}
