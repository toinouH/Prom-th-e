// SPDX-License-Identifier: MIT
//! Lecture des entités `.owentity` 2.x écrites par DataTool (`extract-maps`).
//!
//! Format établi d'après le code d'écriture de DataTool
//! (`DataTool/SaveLogic/Entity.cs`, OWLib, MIT) et vérifié sur un export :
//!
//! ```text
//! "owentity" ; u16 majeure (2) ; u16 mineure ;
//! nom ; modèle (dossier sous Models/, ex. « 000000000598.00C », ou « null ») ;
//! effet (ou « null ») ; u32 × 3 (index de l'entité, du modèle, de l'effet) ;
//! i32 enfants, chacun : nom ; u64 point d'attache ; u64 identifiant ;
//!   u32 × 2 (leurs index) ; nom du point d'attache (ou « null ») ;
//! model look (ex. « 0000000004C9.01A », ou « null ») ; dossier de base des
//! chemins, relatif au fichier (ex. « ../.. »).
//! ```
//!
//! Chaînes au format .NET (longueur en entier variable, puis UTF-8). Seuls
//! le modèle, son model look et, pour un héros, les enfants accrochés à des
//! points d'attache du squelette (son arme) servent ; pas les effets.

use crate::reader::{ReadResult, Reader};

/// Enfants au plus (garde-fou).
const MAX_CHILDREN: usize = 4096;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entity {
    /// Dossier du modèle sous `Models/`, sans « null ».
    pub model: Option<String>,
    /// Nom du model look (sans le suffixe de type).
    pub look: Option<String>,
    /// Entités accrochées à celle-ci (pas placées sur une carte).
    pub children: Vec<Child>,
    /// Dossier de base des chemins, relatif au fichier de l'entité.
    pub base: String,
}

/// Entité accrochée à une autre.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Child {
    /// Nom de son fichier, sous `Entities/<nom>/`.
    pub name: String,
    /// Point d'attache du modèle (« hardpoint_000A »), sans « null ».
    pub point: Option<String>,
}

fn named(text: String) -> Option<String> {
    (text != "null" && !text.is_empty()).then_some(text)
}

pub fn read(data: &[u8]) -> ReadResult<Entity> {
    let mut r = Reader::new(data);
    if r.string()? != "owentity" {
        return r.error("en-tête owentity absent");
    }
    let major = r.u16()?;
    let _minor = r.u16()?;
    if major != 2 {
        return r.error(format!("version owentity {major} non prise en charge"));
    }
    let _name = r.string()?;
    let model = named(r.string()?);
    let _effect = r.string()?;
    for _ in 0..3 {
        r.u32()?;
    }
    let count = r.count_i32("enfants")?;
    if count > MAX_CHILDREN {
        return r.error("trop d'enfants");
    }
    let mut children = Vec::new();
    for _ in 0..count {
        let name = r.string()?;
        r.u64()?;
        r.u64()?;
        r.u32()?;
        r.u32()?;
        let point = named(r.string()?);
        children.push(Child { name, point });
    }
    let look = named(r.string()?).map(|look| match look.split_once('.') {
        Some((stem, _)) => stem.to_owned(),
        None => look,
    });
    let base = r.string()?.replace('\\', "/");
    Ok(Entity {
        model,
        look,
        children,
        base,
    })
}

/// Chemins du modèle et du model look d'une entité, relatifs au dossier de
/// la carte, d'après le chemin de l'entité (relatif lui aussi). `None` sans
/// modèle ou si le dossier de base sort de celui de la carte.
pub fn resolve(entity_path: &str, entity: &Entity) -> Option<(String, String)> {
    let model = entity.model.as_ref()?;
    let mut parts: Vec<&str> = entity_path.split('/').collect();
    parts.pop();
    for step in entity.base.split('/') {
        match step {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    let root: String = parts.iter().map(|p| format!("{p}/")).collect();
    let stem = model
        .split_once('.')
        .map_or(model.as_str(), |(stem, _)| stem);
    let model_path = format!("{root}Models/{model}/{stem}.owmdl");
    let look_path = entity.look.as_ref().map_or_else(String::new, |look| {
        format!("{root}Models/{model}/ModelLooks/{look}.owmat")
    });
    Some((model_path, look_path))
}

/// Table livrée des entités écartées.
pub const DEFAULT_EXCLUDED: &str = include_str!("../data/excluded-entities.toml");

/// Modèles d'entités à ne pas placer (index de ressource du modèle).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Excluded {
    models: std::collections::BTreeSet<u64>,
}

#[derive(serde::Deserialize)]
struct ExcludedFile {
    #[serde(default)]
    entity: Vec<ExcludedEntry>,
}

#[derive(serde::Deserialize)]
struct ExcludedEntry {
    model: String,
    #[allow(dead_code)]
    reason: String,
}

/// Index hexadécimal du nom d'un modèle (« 00000000F891.00C » ou
/// « …/00000000F891.owmdl »).
fn model_index(text: &str) -> Option<u64> {
    let name = text.rsplit('/').next()?;
    let stem = name.split('.').next()?;
    let stem = stem.trim_start_matches("0x");
    u64::from_str_radix(stem, 16).ok()
}

impl Excluded {
    pub fn parse(text: &str) -> Result<Self, String> {
        let file: ExcludedFile = toml::from_str(text).map_err(|e| e.to_string())?;
        let models = file
            .entity
            .iter()
            .map(|e| model_index(&e.model).ok_or(format!("modèle « {} » illisible", e.model)))
            .collect::<Result<_, _>>()?;
        Ok(Self { models })
    }

    pub fn builtin() -> Self {
        Self::parse(DEFAULT_EXCLUDED).expect("table livrée valide")
    }

    /// Vrai si le modèle (chemin du `.owmdl`) est écarté.
    pub fn contains(&self, model: &str) -> bool {
        model_index(model).is_some_and(|index| self.models.contains(&index))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn string(out: &mut Vec<u8>, text: &str) {
        let mut len = text.len();
        loop {
            let byte = (len & 0x7F) as u8;
            len >>= 7;
            if len == 0 {
                out.push(byte);
                break;
            }
            out.push(byte | 0x80);
        }
        out.extend_from_slice(text.as_bytes());
    }

    /// Entité de test, comme l'écrit DataTool.
    pub(crate) fn entity_bytes(model: &str, look: &str, children: u32) -> Vec<u8> {
        let mut out = Vec::new();
        string(&mut out, "owentity");
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        string(&mut out, "00000000005F");
        string(&mut out, model);
        string(&mut out, "null");
        for index in [0x5Fu32, 0x598, 0] {
            out.extend_from_slice(&index.to_le_bytes());
        }
        out.extend_from_slice(&children.to_le_bytes());
        for _ in 0..children {
            string(&mut out, "00000000037E.003");
            out.extend_from_slice(&[0; 8 + 8 + 4 + 4]);
            string(&mut out, "hardpoint_0076");
        }
        string(&mut out, look);
        string(&mut out, "../..");
        out
    }

    #[test]
    fn reads_model_and_look() {
        let entity = read(&entity_bytes("000000000598.00C", "0000000004C9.01A", 1)).unwrap();
        assert_eq!(entity.model.as_deref(), Some("000000000598.00C"));
        assert_eq!(entity.look.as_deref(), Some("0000000004C9"));
        assert_eq!(entity.children.len(), 1);
        let (model, look) = resolve(
            "Entities/00000000005F.003/00000000005F.003.owentity",
            &entity,
        )
        .unwrap();
        assert_eq!(model, "Models/000000000598.00C/000000000598.owmdl");
        assert_eq!(
            look,
            "Models/000000000598.00C/ModelLooks/0000000004C9.owmat"
        );
    }

    #[test]
    fn spawn_doors_are_set_aside() {
        let excluded = Excluded::builtin();
        assert!(excluded.contains("Models/00000000F891.00C/00000000F891.owmdl"));
        assert!(!excluded.contains("Models/000000001986.00C/000000001986.owmdl"));
        assert!(Excluded::parse("[[entity]]\nmodel = \"zz\"\nreason = \"t\"").is_err());
    }

    #[test]
    fn entities_without_model_or_escaping_paths_are_skipped() {
        let effect = read(&entity_bytes("null", "null", 0)).unwrap();
        assert_eq!(resolve("Entities/a/a.owentity", &effect), None);
        let mut far = read(&entity_bytes("000000000598.00C", "null", 0)).unwrap();
        far.base = "../../..".into();
        assert_eq!(resolve("Entities/a/a.owentity", &far), None);
        assert!(read(b"\x08owentitz").is_err());
    }
}
