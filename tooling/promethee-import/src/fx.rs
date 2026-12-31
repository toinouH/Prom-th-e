// SPDX-License-Identifier: MIT
//! Effets visuels d'une capacité, traduits d'un export de `stu-dump`.
//!
//! Le graphe dit quel effet (`.00D`) part au début, le long et à la fin de la
//! capacité. L'effet est un arbre de blocs : des composants (`ECMP`), qui
//! citent par leur numéro des pistes (`ECTR`) : courbes, constantes, attributs.
//! Un émetteur (`ECEE`) fait naître des particules, que dessine un `ECPR`
//! (image) ou un `ECRR` (ruban) du même groupe.
//!
//! Les couleurs d'un matériau sont des lignes de 256 texels : dégradé selon la
//! luminosité de l'image, courbes selon l'âge. On les range d'après leur allure ;
//! ce qui n'a pas de couleur reconnue est signalé et laissé de côté.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use client_assets::fx::{FORMAT, FRAMES, Fx, FxFile, Layer, MOST, Shape, Spread};
use promethee_kits::Button;
use serde::Deserialize;
use serde_json::Value;

use crate::effects::Pixels;
use crate::ramp;

/// Attributs d'une particule.
const SIZE: u32 = 0x3980_35C7;
const TURN: u32 = 0x6365_DE69;
const PLACE: u32 = 0x6B8E_8F77;
const AIM: u32 = 0x137A_BD2B;
/// Textures d'un matériau d'effet : ses couleurs, et ses tailles selon l'âge.
const COLORS: &str = "65BCF745";
const SIZES: &str = "12BBC7D3";
/// Côté d'une vignette (double pour une grande image), et longueur de l'image d'un ruban, en pixels.
const CELL: u32 = 64;
const LENGTH: u32 = 128;
/// Au-delà, ce n'est plus une taille selon l'âge.
const ELSEWHERE: f32 = 10.0;
/// Hauteur d'un effet que rien ne précise, en mètres.
const HEIGHT: f32 = 1.0;

/// Nœud du retour en arrière : ses effets sont ceux qu'appellent son début et
/// sa fin. Nœud du bond : il porte les siens.
pub(crate) const REWIND: &str = "STU_41B3FC2B";
const BLINK: &str = "STUStatescriptStateBlinkEffect";

/// Quand joue un effet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum When {
    Start,
    Trail,
    End,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Block {
    pub(crate) tag: String,
    #[serde(default)]
    data: String,
    #[serde(default)]
    pub(crate) blocks: Vec<Block>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Effect {
    pub(crate) blocks: Vec<Block>,
}

#[derive(Debug, Deserialize)]
struct Material {
    #[serde(default)]
    textures: Vec<Texture>,
}

#[derive(Debug, Deserialize)]
struct Texture {
    name: String,
    texture: String,
}

/// Données d'un bloc.
pub(crate) struct Bytes(pub(crate) Vec<u8>);

impl Bytes {
    pub(crate) fn of(block: &Block) -> Self {
        let digit = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
        let (pairs, _) = block.data.as_bytes().as_chunks::<2>();
        Self(
            pairs
                .iter()
                .map(|[a, b]| digit(*a) << 4 | digit(*b))
                .collect(),
        )
    }

    pub(crate) fn u16(&self, index: usize) -> Option<u16> {
        let bytes = self.0.get(index * 2..index * 2 + 2)?;
        Some(u16::from_le_bytes(bytes.try_into().ok()?))
    }

    pub(crate) fn u32(&self, at: usize) -> Option<u32> {
        let bytes = self.0.get(at..at + 4)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    }

    pub(crate) fn u64(&self, at: usize) -> Option<u64> {
        let bytes = self.0.get(at..at + 8)?;
        Some(u64::from_le_bytes(bytes.try_into().ok()?))
    }

    pub(crate) fn f32(&self, at: usize) -> Option<f32> {
        self.u32(at).map(f32::from_bits).filter(|v| v.is_finite())
    }
}

/// Première valeur d'une piste, et son étendue si elle est tirée au hasard.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Track {
    value: [f32; 4],
    spread: f32,
}

impl Track {
    fn read(track: &Block) -> Option<Self> {
        let block = track.blocks.first()?;
        let data = Bytes::of(block);
        let vector = |at: usize| Some([0, 4, 8, 12].map(|i| data.f32(at + i).unwrap_or(0.0)));
        match block.tag.as_str() {
            "ECCV" => {
                let at = data.u32(0)? as usize;
                // Deux moitiés : nombre de clés, puis au hasard ou non.
                let random = data.u16(9)? != 0;
                Some(Self {
                    value: vector(at)?,
                    spread: if random { data.f32(at + 16)? } else { 0.0 },
                })
            }
            "ECCN" => Some(Self {
                value: vector(0)?,
                spread: 0.0,
            }),
            _ => None,
        }
    }

    fn spread(self) -> Spread {
        [self.value[0], self.spread]
    }
}

/// Zone où naissent des particules, autour du centre de l'effet.
#[derive(Clone, Copy, Debug, Default)]
struct Zone {
    radius: f32,
    tall: Spread,
    /// Un trait : le long du bond.
    along: bool,
}

impl Zone {
    fn read(block: &Block, track: impl Fn(u16) -> Option<Track>) -> Self {
        let Some(shape) = block.blocks.first() else {
            return Self::default();
        };
        let data = Bytes::of(shape);
        let field = |index: usize| track(data.u16(index)?);
        let radius = |index: usize| field(index).map_or(0.0, |t| t.value[0].abs());
        match shape.tag.as_str() {
            // Sphère : rayon intérieur, extérieur.
            "ESGs" => Self {
                radius: radius(1),
                ..Self::default()
            },
            // Cylindre : hauteur, rayons.
            "ESGC" => Self {
                radius: radius(2).max(radius(4)),
                tall: field(0).map_or([0.0; 2], Track::spread),
                ..Self::default()
            },
            "ESGD" => Self {
                along: true,
                ..Self::default()
            },
            // Point, ou forme inconnue.
            _ => Self::default(),
        }
    }
}

/// Un émetteur, lu pour ce qu'on sait jouer.
#[derive(Debug, Default)]
struct Emitter {
    rate: f32,
    count: Option<Spread>,
    life: Option<Spread>,
    speed: Spread,
    /// Direction unique ; sinon, vers l'extérieur.
    aim: Option<[f32; 3]>,
    size: Option<Spread>,
    spin: bool,
    /// Numéro de la forme où naissent les particules.
    place: Option<u16>,
}

impl Emitter {
    fn read(
        block: &Block,
        track: impl Fn(u16) -> Option<Track>,
        place: impl Fn(u16) -> Option<u16>,
    ) -> Self {
        let data = Bytes::of(block);
        let field = |index: usize| track(data.u16(index)?);
        let mut emitter = Self {
            rate: field(1).map_or(0.0, |t| t.value[0]),
            count: field(2).map(Track::spread),
            life: field(4).map(Track::spread),
            speed: field(7).map_or([0.0; 2], Track::spread),
            ..Self::default()
        };
        // Attributs écrits à la naissance, puis la piste de chacun.
        for write in block.blocks.iter().filter(|b| b.tag == "EAWP") {
            let data = Bytes::of(write);
            let table = |at: usize| data.u32(at).map(|at| at as usize);
            let (Some(names), Some(tracks), Some(count)) = (table(0), table(8), table(16)) else {
                continue;
            };
            for index in 0..count.min(16) {
                let (Some(name), Some(from)) =
                    (data.u32(names + index * 4), data.u16(tracks / 2 + index))
                else {
                    continue;
                };
                if name == PLACE {
                    emitter.place = place(from);
                }
                let Some(value) = track(from) else { continue };
                match name {
                    SIZE => emitter.size = Some(value.spread()),
                    AIM => {
                        let [x, y, z, _] = value.value;
                        emitter.aim = Some([x, y, z].map(|part| part.clamp(-1.0, 1.0)));
                    }
                    TURN => emitter.spin = value.spread > 1.0,
                    _ => {}
                }
            }
        }
        emitter
    }
}

/// Une ligne de la texture de couleurs d'un matériau.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    /// Couleur selon la luminosité de l'image ; vrai : la version ennemie.
    Ramp(bool),
    /// Couleur unie.
    Tint(bool),
    /// Opacité selon l'âge, puis couleur unie dans les trois derniers nombres.
    Packed(bool),
    /// Intensité de chaque couleur selon l'âge.
    Gain,
    Other,
}

const SAMPLES: usize = 32;
type Curve = [f32; SAMPLES];
type Texels = Vec<[f32; 4]>;

fn sample(row: &[[f32; 4]], at: f32) -> [f32; 4] {
    let last = row.len() - 1;
    let along = at.clamp(0.0, 1.0) * last as f32;
    let index = (along as usize).min(last);
    let (a, b) = (row[index], row[(index + 1).min(last)]);
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * along.fract())
}

fn constant(row: &[[f32; 4]], channels: &[usize]) -> bool {
    let same = |c: usize| row.iter().all(|texel| (texel[c] - row[0][c]).abs() < 2e-3);
    channels.iter().all(|c| same(*c))
}

/// La version ennemie est rouge, l'autre bleue ; rien si ce n'est ni l'un ni
/// l'autre.
fn camp([red, _, blue]: [f32; 3]) -> Option<bool> {
    ((red - blue).abs() > 0.15 * red.max(blue)).then_some(red > blue)
}

fn kind(row: &[[f32; 4]]) -> Row {
    let rgb = |texel: &[f32; 4]| [texel[0], texel[1], texel[2]];
    let peak = row.iter().flat_map(rgb).fold(0.0, f32::max);
    let [first, last] = [row[0], row[row.len() - 1]].map(|t| rgb(&t));
    if constant(row, &[1, 2, 3]) && !constant(row, &[0]) {
        let [_, r, g, b] = row[0];
        return match camp([r, g, b]) {
            Some(enemy) if r.max(b) > 0.2 => Row::Packed(enemy),
            _ => Row::Other,
        };
    }
    if constant(row, &[0, 1, 2]) {
        // Un zéro ou des nombres ronds : des réglages, pas une couleur.
        let whole = first.iter().all(|c| c.fract().abs() < 1e-3) || first.iter().any(|c| *c < 0.01);
        return match camp(first) {
            Some(enemy) if peak > 0.2 && !whole => Row::Tint(enemy),
            None if peak > 1.2 => Row::Gain,
            _ => Row::Other,
        };
    }
    if peak > 1.2 && last.iter().zip(first).all(|(b, a)| *b <= a && *b > 0.0) {
        return Row::Gain;
    }
    let sum = |c: usize| row.iter().map(|t| t[c]).sum::<f32>() / row.len() as f32;
    let Some(enemy) = camp([sum(0), sum(1), sum(2)]) else {
        return Row::Other;
    };
    let rises = last.iter().zip(first).all(|(b, a)| *b >= a - 0.05);
    let ordered = row.iter().all(|t| {
        let [low, high] = if enemy { [t[2], t[0]] } else { [t[0], t[2]] };
        t[1] >= low - 0.05 && t[1] <= high + 0.05
    });
    if rises && ordered && last.iter().all(|c| *c > 0.3) {
        Row::Ramp(enemy)
    } else {
        Row::Other
    }
}

/// Courbe d'un nombre d'une ligne.
fn curve(row: &[[f32; 4]], channel: usize) -> Curve {
    std::array::from_fn(|i| sample(row, i as f32 / (SAMPLES - 1) as f32)[channel])
}

/// Va de un à zéro sans remonter : le profil d'une image, du centre au bord,
/// quand l'image est unie.
fn falls(curve: &Curve) -> bool {
    let down = curve.windows(2).all(|pair| pair[1] <= pair[0] + 0.01);
    down && (0.9..1.1).contains(&curve[0]) && curve[SAMPLES - 1].abs() < 0.06
}

/// Opacité selon l'âge. Le jeu ne l'écrit pas toujours : une particule peut
/// finir en rapetissant, ou d'un coup ; elle garde alors tout son éclat.
fn fading(rows: &[Texels], uniform: bool) -> Curve {
    let mut found: Option<(u8, Curve)> = None;
    for row in rows {
        let kind = kind(row);
        let channels: &[usize] = match kind {
            Row::Ramp(_) => &[3],
            Row::Packed(_) => &[0],
            Row::Other => &[0, 3],
            Row::Tint(_) | Row::Gain => &[],
        };
        for &c in channels.iter().filter(|c| !constant(row, &[**c])) {
            let curve = curve(row, c);
            let (first, last) = (curve[0], curve[SAMPLES - 1]);
            let bounded = curve.iter().all(|v| (-0.02..=1.1).contains(v));
            let (low, ends) = (first < 0.1, last.abs() < 0.06);
            if !bounded || !(low || ends) || (uniform && falls(&curve)) {
                continue;
            }
            // Qui monte puis descend : sûrement l'âge. Qui ne fait que
            // descendre peut aussi être un bord d'image.
            let rank = match kind {
                Row::Ramp(_) | Row::Packed(_) => 0,
                _ if low && ends => 1,
                _ if c == 0 => 2,
                _ => 3,
            };
            if found.as_ref().is_none_or(|(best, _)| rank < *best) {
                found = Some((rank, curve));
            }
        }
    }
    found.map_or([1.0; SAMPLES], |(_, curve)| curve)
}

/// Couleurs d'un matériau, prêtes à peindre son image.
#[derive(Debug)]
struct Paint {
    ramp: Option<Texels>,
    tint: [f32; 3],
    gain: Option<Texels>,
    fade: Curve,
    /// Du centre au bord, pour une image unie.
    profile: Option<Curve>,
    /// Seules les couleurs de la version ennemie (rouge) y sont.
    enemy: bool,
}

impl Paint {
    fn read(rows: &[Texels], uniform: bool) -> Result<Self, String> {
        let kinds: Vec<Row> = rows.iter().map(|row| kind(row)).collect();
        let find = |wanted: Row| {
            let at = kinds.iter().position(|kind| *kind == wanted)?;
            Some(&rows[at])
        };
        let profile = rows.iter().map(|row| curve(row, 3)).find(falls);
        if uniform && profile.is_none() {
            return Err("image unie, sans profil".to_owned());
        }
        // La couleur d'une rampe occupe parfois les trois derniers nombres.
        let shifted: Vec<Texels> = rows
            .iter()
            // Un nombre à part, qui change avec l'âge.
            .filter(|row| !constant(row, &[0]) && !constant(row, &[3]))
            .map(|row| row.iter().map(|[x, r, g, b]| [*r, *g, *b, *x]).collect())
            .collect();
        for enemy in [false, true] {
            let last = shifted.iter().find(|row| kind(row) == Row::Ramp(enemy));
            let ramp = find(Row::Ramp(enemy)).or(last);
            let packed = find(Row::Packed(enemy)).map(|row| [row[0][1], row[0][2], row[0][3]]);
            let flat = find(Row::Tint(enemy)).map(|row| [row[0][0], row[0][1], row[0][2]]);
            let tint = packed.or(flat);
            if ramp.is_none() && tint.is_none() {
                continue;
            }
            return Ok(Self {
                ramp: ramp.cloned(),
                tint: tint.unwrap_or([1.0; 3]),
                gain: find(Row::Gain).cloned(),
                fade: fading(rows, uniform),
                profile: profile.filter(|_| uniform),
                enemy,
            });
        }
        Err("aucune couleur reconnue".to_owned())
    }

    /// Luminosité d'un point de l'image ; `u` et `v` de 0 à 1.
    fn light(&self, image: &Pixels, u: f32, v: f32) -> f32 {
        let Some(profile) = &self.profile else {
            return f32::from(image.at(u, v)[0]) / 255.0;
        };
        let away = (u - 0.5).hypot(v - 0.5) * 2.0;
        if away < 1.0 {
            along(profile, away)
        } else {
            0.0
        }
    }

    /// Couleur affichée d'un point de luminosité `light`, à l'âge `age`.
    fn color(&self, light: f32, age: f32) -> [u8; 4] {
        let light = (light * along(&self.fade, age)).clamp(0.0, 1.0);
        let gain = self.gain.as_ref().map_or([1.0; 4], |row| sample(row, age));
        let color = match &self.ramp {
            Some(ramp) => {
                let [r, g, b, _] = sample(ramp, light);
                // Une rampe ne part pas toujours du noir : l'image la coupe.
                let dark = ramp[0][..3].iter().all(|c| *c < 0.01);
                [r, g, b].map(|c| if dark { c } else { c * light })
            }
            None => [light; 3],
        };
        // Les intensités dépassent 1 ; on garde la teinte en les comprimant.
        let part = |i: usize| {
            let shown = 1.0 - (-color[i] * gain[i] * self.tint[i]).exp();
            (shown.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0).round() as u8
        };
        [part(0), part(1), part(2), 255]
    }
}

fn along(curve: &Curve, at: f32) -> f32 {
    let at = at.clamp(0.0, 1.0) * (SAMPLES - 1) as f32;
    let (low, high) = (at as usize, (at as usize + 1).min(SAMPLES - 1));
    curve[low] + (curve[high] - curve[low]) * at.fract()
}

/// Export de `stu-dump`, et ce qu'on y a déjà lu.
struct Dump<'a>(&'a Path);

impl Dump<'_> {
    fn text(&self, name: &str) -> Result<String, String> {
        let path = self.0.join(name);
        let text = std::fs::read_to_string(&path);
        let text = text.map_err(|e| format!("{} : {e}", path.display()))?;
        Ok(text.trim_start_matches('\u{feff}').to_owned())
    }

    fn json<T: for<'de> Deserialize<'de>>(&self, name: &str) -> Result<T, String> {
        serde_json::from_str(&self.text(name)?).map_err(|e| format!("{name} : {e}"))
    }

    fn texture(&self, texture: &Texture) -> Result<Vec<u8>, String> {
        let path = self.0.join(format!("{}.dds", texture.texture));
        std::fs::read(&path).map_err(|e| format!("{} : {e}", path.display()))
    }
}

/// Numéro d'une fiche du jeu, écrit comme `stu-dump`, sans son type.
pub(crate) fn number(guid: u64) -> String {
    format!("{:012X}", guid & 0xFFFF_FFFF_FFFF)
}

/// Une couche et son image.
type Painted = (Layer, Vec<u8>);

fn layers(dump: &Dump, effect: &str, name: &str) -> Result<(Vec<Painted>, Vec<String>), String> {
    let file: Effect = dump.json(&format!("{effect}.00D.json"))?;
    let root = file.blocks.first().ok_or("effet vide")?;
    let tracks: Vec<Option<Track>> = root
        .blocks
        .iter()
        .filter(|block| block.tag == "ECTR")
        .map(Track::read)
        .collect();
    let track = |index: u16| tracks.get(usize::from(index)).copied().flatten();
    // Une piste peut renvoyer à une forme de naissance.
    let places: Vec<Option<u16>> = root
        .blocks
        .iter()
        .filter(|block| block.tag == "ECTR")
        .map(|block| {
            let from = block.blocks.first().filter(|b| b.tag == "ECSD")?;
            Bytes::of(from).u16(0)
        })
        .collect();
    let place = |index: u16| places.get(usize::from(index)).copied().flatten();
    let zones: Vec<Zone> = root
        .blocks
        .iter()
        .filter(|block| block.tag == "ECSG")
        .map(|block| Zone::read(block, track))
        .collect();
    // Repères : décalage au-dessus d'un point d'attache.
    let height = root.blocks.iter().filter(|block| block.tag == "ESHT");
    let mut heights = height.filter_map(|block| {
        let data = Bytes::of(block);
        let place = [4, 6].into_iter().filter_map(|at| track(data.u16(at)?));
        let mut up = place
            .map(|t| t.value)
            .filter(|[x, y, z, _]| x.abs() < 0.1 && z.abs() < 0.1 && (0.5..2.0).contains(y));
        up.next().map(|[_, y, ..]| y)
    });
    let height = heights.next().unwrap_or(HEIGHT);

    // Composants : numéro, groupe, moments, et leurs blocs.
    struct Component<'a> {
        group: Option<u16>,
        start: f32,
        length: f32,
        blocks: &'a [Block],
    }
    let components: Vec<Component> = root
        .blocks
        .iter()
        .filter(|block| block.tag == "ECMP")
        .filter_map(|block| {
            let data = Bytes::of(block);
            Some(Component {
                group: data.u16(30).filter(|group| *group != u16::MAX),
                start: data.f32(0x70)?,
                length: data.f32(0x74)?,
                blocks: &block.blocks,
            })
        })
        .collect();
    let emitters = |group: Option<u16>| {
        let same = components.iter().filter(move |c| c.group == group);
        same.flat_map(|c| {
            let own = c.blocks.iter().filter(|b| b.tag == "ECEE");
            own.map(move |block| (c.start, c.length, block))
        })
    };

    let (mut done, mut problems) = (Vec::new(), Vec::new());
    for component in &components {
        let drawn = component
            .blocks
            .iter()
            .find(|b| matches!(b.tag.as_str(), "ECPR" | "ECRR"));
        let Some(drawn) = drawn else { continue };
        let ribbon = drawn.tag == "ECRR";
        let paint = || {
            let setup = drawn.blocks.iter().find(|b| b.tag == "ECSS");
            let id = setup.and_then(|b| Bytes::of(b).u64(8));
            let id = number(id.ok_or("pas de matériau")?);
            let material: Material = dump.json(&format!("{id}.008.json"))?;
            let (image, paint) = material.paint(dump)?;
            Ok::<_, String>((id, image, paint))
        };
        let result = paint().and_then(|(id, image, paint)| {
            if paint.enemy {
                // La même couche existe en bleu : le jeu choisit selon le camp.
                return Ok(None);
            }
            let (start, emit, block) = emitters(component.group)
                .next()
                .ok_or("aucun émetteur dans son groupe")?;
            let emitter = Emitter::read(block, track, place);
            let zone = emitter.place.and_then(|zone| zones.get(usize::from(zone)));
            // Un emplacement que rien ne dit : le trait du bond, s'il y en a un.
            let line = || {
                zones
                    .iter()
                    .find(|zone| zone.along && emitter.place.is_none())
            };
            let zone = zone.or_else(line).copied().unwrap_or_default();
            let life = emitter.life.ok_or("durée de vie inconnue")?;
            let size = emitter.size.ok_or("taille inconnue")?;
            let (growth, turn) = growth(dump, &id)?;
            let shape = if ribbon {
                Shape::Ribbon
            } else {
                let [count, more] = emitter.count.unwrap_or([1.0, 0.0]);
                let count = count.min(MOST);
                Shape::Sprite {
                    count: [count, more.min(MOST - count)],
                    rate: if emit > 0.0 { emitter.rate } else { 0.0 },
                    speed: emitter.speed,
                    spin: emitter.spin,
                    turn,
                    radius: zone.radius,
                    tall: zone.tall,
                    along: zone.along,
                    aim: emitter.aim,
                }
            };
            let file = format!("{name}_{}.dds", done.len());
            let layer = Layer {
                image: file,
                start,
                emit,
                height,
                life,
                size,
                growth,
                shape,
            };
            layer.check()?;
            let image = if ribbon {
                strip(&image, &paint)
            } else {
                {
                    // Une grande image a besoin de plus de détails.
                    let widest = growth.into_iter().fold(0.0, f32::max) * size[0];
                    cells(&image, &paint, if widest > 2.0 { CELL * 2 } else { CELL })
                }
            };
            Ok(Some((layer, image.to_dds())))
        });
        match result {
            Ok(Some(layer)) => done.push(layer),
            Ok(None) => {}
            Err(problem) => problems.push(format!("effet {} : {problem}", short(effect))),
        }
    }
    Ok((done, problems))
}

fn short(id: &str) -> &str {
    id.trim_start_matches('0')
}

/// Lignes d'une texture de courbes.
fn rows(dds: &[u8]) -> Result<Vec<Vec<[f32; 4]>>, String> {
    ramp::rows(dds)
        .filter(|rows| !rows.is_empty())
        .ok_or_else(|| "courbes de couleur illisibles".to_owned())
}

/// Taille selon l'âge et angle parcouru : les deux premiers nombres de la
/// première ligne des tailles.
fn growth(dump: &Dump, material: &str) -> Result<([f32; FRAMES], f32), String> {
    let still = ([1.0; FRAMES], 0.0);
    let material: Material = dump.json(&format!("{material}.008.json"))?;
    let Some(texture) = material.textures.iter().find(|t| t.name == SIZES) else {
        return Ok(still);
    };
    let Ok(rows) = rows(&dump.texture(texture)?) else {
        return Ok(still);
    };
    let at = |frame: usize| sample(&rows[0], frame as f32 / (FRAMES - 1) as f32);
    let size = |frame: usize| at(frame)[0].max(0.0);
    let turn = at(FRAMES - 1)[1] - at(0)[1];
    if size(0) >= ELSEWHERE {
        // Des étincelles de quelques centimètres : ces grands nombres servent
        // à autre chose. On n'en garde que l'allure.
        return Ok((std::array::from_fn(|frame| size(frame) / size(0)), 0.0));
    }
    let turn = if turn > 1.0 { turn } else { 0.0 };
    Ok((std::array::from_fn(size), turn))
}

/// Images d'un matériau : la forme, puis le bruit qui la déchire.
struct Shapes {
    shape: Pixels,
    noise: Option<Pixels>,
}

impl Material {
    fn paint(&self, dump: &Dump) -> Result<(Shapes, Paint), String> {
        let mut problem = "pas d'image".to_owned();
        let mut images = Vec::new();
        for texture in &self.textures {
            if texture.name != COLORS && texture.name != SIZES {
                match Pixels::read(&dump.texture(texture)?) {
                    Ok(pixels) => images.push(pixels),
                    Err(error) => problem = error,
                }
            }
        }
        if images.is_empty() {
            return Err(problem);
        }
        let shape = images.remove(0);
        // Une image à deux nombres déplace les autres : elle ne se voit pas.
        let noise = images.into_iter().find(Pixels::single);
        let colors = self.textures.iter().find(|t| t.name == COLORS);
        let colors = colors.ok_or("pas de couleurs")?;
        let rows = rows(&dump.texture(colors)?)?;
        let paint = Paint::read(&rows, shape.uniform())?;
        Ok((Shapes { shape, noise }, paint))
    }
}

/// Vignettes d'une particule, de sa naissance à sa fin.
fn cells(image: &Shapes, paint: &Paint, side: u32) -> Pixels {
    Pixels::draw(side * FRAMES as u32, side, |u, v| {
        let along = u * FRAMES as f32;
        let age = along.floor() / (FRAMES - 1) as f32;
        paint.color(paint.light(&image.shape, along.fract(), v), age)
    })
}

/// Ruban : son âge en long, son profil en travers. Le bruit est étiré dans la
/// longueur, comme le ruban l'est par la course.
fn strip(image: &Shapes, paint: &Paint) -> Pixels {
    Pixels::draw(LENGTH, CELL / 2, |u, v| {
        let noise = image.noise.as_ref().map_or(1.0, |noise| {
            let light = noise.at((u * 2.0).fract(), v / 2.0)[0];
            (f32::from(light) / 255.0 * 2.0).min(1.0)
        });
        paint.color(paint.light(&image.shape, 0.5, v) * noise, u)
    })
}

/// Effets que déclenche un graphe, et quand.
fn triggers(graph: &Value) -> Vec<(When, String)> {
    let mut known = HashMap::new();
    index(graph, &mut known);
    let follow = |value| follow(value, &known);
    let effect = |value: &Value| effect(value, &known);
    let mut found = Vec::new();
    let nodes = graph["m_nodes"].as_array().map_or(&[][..], Vec::as_slice);
    for node in nodes.iter().map(follow) {
        match node["$type"].as_str() {
            Some(BLINK) => {
                let own = [(When::Start, "m_78EE3D16"), (When::Trail, "m_3024B8FC")];
                found.extend(
                    own.into_iter()
                        .filter_map(|(when, f)| Some((when, effect(&node[f])?))),
                );
            }
            Some(REWIND) => {
                for (when, plug) in [(When::Start, "m_onBeginPlug"), (When::End, "m_onEndPlug")] {
                    let links = follow(&node[plug])["m_links"].as_array();
                    for link in links.into_iter().flatten().map(follow) {
                        // Un lien mène à une prise, qui appartient à un nœud.
                        let ends = link.as_object().into_iter().flat_map(|link| link.values());
                        for end in ends.map(|end| follow(&follow(end)["m_parentNode"])) {
                            if end["$type"] == "STUStatescriptActionEffect" {
                                let own = end.as_object().into_iter().flat_map(|end| end.values());
                                found.extend(own.filter_map(|v| Some((when, effect(v)?))));
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    found.sort();
    found.dedup();
    found
}

/// Effet qu'un nœud cite dans un de ses champs.
pub(crate) fn effect(value: &Value, known: &HashMap<u64, &Value>) -> Option<String> {
    // Le champ tient l'effet lui-même, ou un réglage qui le tient.
    let effect = &follow(value, known)["m_effect"];
    let effect = effect
        .as_str()
        .or_else(|| follow(effect, known)["m_effect"].as_str())?;
    let (id, _) = effect.split_once('.')?;
    Some(id.to_owned())
}

pub(crate) fn follow<'a>(value: &'a Value, known: &HashMap<u64, &'a Value>) -> &'a Value {
    let to = value["$ref"].as_u64().and_then(|id| known.get(&id));
    to.copied().unwrap_or(value)
}

pub(crate) fn index<'a>(value: &'a Value, known: &mut HashMap<u64, &'a Value>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| index(item, known)),
        Value::Object(fields) => {
            if let Some(id) = value["$id"].as_u64() {
                known.insert(id, value);
            }
            fields.values().for_each(|field| index(field, known));
        }
        _ => {}
    }
}

/// Fichiers à mettre dans le paquet : leur contenu, et ce qu'on n'a pas su
/// traduire.
#[derive(Debug, Default)]
pub struct Found {
    pub file: FxFile,
    pub images: Vec<(String, Vec<u8>)>,
    pub problems: Vec<String>,
}

/// Lit les effets des capacités ; `graphs` : leurs graphes, par touche.
pub fn read(folder: &Path, graphs: &[(Button, PathBuf)]) -> Result<Found, String> {
    let dump = Dump(folder);
    let mut found = Found::default();
    found.file.format = FORMAT;
    for (button, path) in graphs {
        let name = match button {
            Button::Ability1 => "ability1",
            Button::Ability2 => "ability2",
            Button::SecondaryFire => continue,
        };
        let fx = found.file.abilities.entry(name.to_owned()).or_default();
        for (when, effect) in deep(path, triggers)? {
            let (place, label) = match when {
                When::Start => (&mut fx.start, "start"),
                When::Trail => (&mut fx.trail, "trail"),
                When::End => (&mut fx.end, "end"),
            };
            let image = format!("{name}_{label}_{}", short(&effect).to_lowercase());
            match layers(&dump, &effect, &image) {
                Ok((layers, problems)) => {
                    for (layer, image) in layers {
                        found.images.push((layer.image.clone(), image));
                        place.push(layer);
                    }
                    found.problems.extend(problems);
                }
                Err(problem) => found.problems.push(problem),
            }
        }
    }
    found.file.abilities.retain(|_, fx| *fx != Fx::default());
    found.problems = counted(found.problems);
    Ok(found)
}

/// Chaque message une fois, avec son nombre.
fn counted(mut lines: Vec<String>) -> Vec<String> {
    lines.sort();
    let same = lines.chunk_by(|a, b| a == b);
    same.map(|same| match same.len() {
        1 => same[0].clone(),
        many => format!("{} ({many} couches)", same[0]),
    })
    .collect()
}

/// Un graphe s'emboîte sur des milliers de niveaux : il est lu et relâché dans
/// un fil qui a une grande pile.
pub(crate) fn deep<T: Send + 'static>(path: &Path, work: fn(&Value) -> T) -> Result<T, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{} : {e}", path.display()))?;
    let work = move || {
        let text = text.trim_start_matches('\u{feff}');
        let mut reader = serde_json::Deserializer::from_str(text);
        reader.disable_recursion_limit();
        let graph = Value::deserialize(&mut reader).map_err(|e| e.to_string())?;
        Ok::<_, String>(work(&graph))
    };
    let thread = std::thread::Builder::new().stack_size(1 << 30);
    let thread = thread.spawn(work).map_err(|e| e.to_string())?;
    let found = thread.join().map_err(|_| "graphe illisible".to_owned())?;
    found.map_err(|e| format!("{} : {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(texel: impl Fn(f32) -> [f32; 4]) -> Texels {
        (0..=255u8).map(|i| texel(f32::from(i) / 255.0)).collect()
    }

    /// Les lignes d'un matériau se reconnaissent à leur allure ; la version
    /// ennemie n'est prise que faute de mieux.
    #[test]
    fn rows_are_recognised_by_their_shape() {
        let blue = row(|x| [0.4 * x, 0.1 + 0.8 * x, 0.6 + 0.4 * x, 1.0 - x]);
        let red = row(|x| [0.6 + 0.4 * x, 0.1 + 0.6 * x, 0.4 * x, 0.0]);
        let gain = row(|x| [10.0 - 8.0 * x; 4]);
        let packed = row(|x| [x * (1.0 - x), 0.2, 1.5, 8.0]);
        let round = row(|_| [1.0, 3.0, 0.0, 2.0]);
        assert_eq!(kind(&blue), Row::Ramp(false));
        assert_eq!(kind(&red), Row::Ramp(true));
        assert_eq!(kind(&gain), Row::Gain);
        assert_eq!(kind(&packed), Row::Packed(false));
        assert_eq!(kind(&round), Row::Other);

        let paint = Paint::read(&[red.clone(), blue, gain], false).unwrap();
        assert!(!paint.enemy);
        let [bright, faded] = [0.0, 1.0].map(|age| paint.color(1.0, age));
        assert!(bright[2] > 200 && bright[2] >= bright[0], "{bright:?}");
        assert_eq!(faded[..3], [0, 0, 0]);
        assert!(Paint::read(&[red], false).unwrap().enemy);
        assert!(Paint::read(&[round], false).is_err());
    }

    /// Une image unie n'est ronde que si le matériau donne son profil.
    #[test]
    fn a_plain_image_needs_a_profile() {
        let tint = row(|_| [0.2, 0.8, 4.0, 0.0]);
        assert!(Paint::read(std::slice::from_ref(&tint), true).is_err());
        let profile = row(|x| [0.0, 0.0, 0.0, (1.0 - x).powi(2)]);
        let paint = Paint::read(&[profile, tint], true).unwrap();
        let white = Pixels::draw(4, 4, |_, _| [255; 4]);
        assert!(paint.light(&white, 0.5, 0.5) > 0.95);
        assert_eq!(paint.light(&white, 0.0, 0.0), 0.0);
        // Le profil n'est pas pris pour une opacité.
        assert_eq!(paint.fade, [1.0; SAMPLES]);
    }

    /// Un retour joue les effets qu'appellent son début et sa fin ; un bond,
    /// les siens.
    #[test]
    fn a_graph_tells_when_its_effects_play() {
        let effect = |id: &str| serde_json::json!({ "m_effect": id });
        let plug = |id: &str| {
            serde_json::json!({ "m_links": [{ "m_inputPlug": { "m_parentNode": {
                "$type": "STUStatescriptActionEffect", "m_effect": effect(id) } } }] })
        };
        let rewind = serde_json::json!({ "m_nodes": [
            { "$id": 1, "$type": REWIND, "m_onBeginPlug": plug("BA.00D"), "m_onEndPlug": { "$ref": 2 } },
            { "$id": 3, "$type": "Autre", "m_plug": { "$id": 2, "m_links": plug("BB.00D")["m_links"] } },
        ] });
        let found = |graph| triggers(&graph);
        let expected = [(When::Start, "BA".to_owned()), (When::End, "BB".to_owned())];
        assert_eq!(found(rewind), expected);
        let blink = serde_json::json!({ "m_nodes": [{ "$type": BLINK,
            "m_78EE3D16": effect("18F.00D"),
            "m_3024B8FC": { "m_effect": effect("190.00D") } }] });
        let expected = [
            (When::Start, "18F".to_owned()),
            (When::Trail, "190".to_owned()),
        ];
        assert_eq!(found(blink), expected);
    }
}
