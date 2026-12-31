// SPDX-License-Identifier: MIT
//! `promethee-import` : convertit un export DataTool en paquet Prométhée.
//!
//! ```text
//! promethee-import --kind hero --name <nom> --out <dossier resources> <modèle.owmdl>
//! promethee-import --kind map --name <nom> --out <dossier resources> <carte.owmap>
//! promethee-import --glb <sortie.glb> <modèle.owmdl | carte.owmap>
//! promethee-import --clips <dossier> [modèle.owmdl]
//! promethee-import --abilities <dossier de stu-dump>
//! ```
//!
//! Une carte (`.owmap`) est lue avec les modèles qu'elle place : DataTool les
//! range à côté d'elle (`Models/<nom>/<n>.owmdl`). Chaque modèle distinct
//! devient un maillage glTF, chaque placement un nœud (instances).
//!
//! La première forme passe le glTF produit à `promethee-pack` et écrit le
//! paquet dans `<dossier resources>/<heroes|maps>/<nom>/`. La seconde écrit
//! seulement le `.glb`, pour l'inspecter dans un visualiseur. La dernière
//! décrit les animations `.owanimclip` d'un dossier (durée, os, boucle), et les
//! os que le modèle connaît. `--abilities` montre les capacités reconnues dans
//! un export de `stu-dump` ; `--logic` les met dans le paquet d'un héros.

use std::path::PathBuf;
use std::process::ExitCode;

use promethee_import::animations::{LEFT_POINT, Table, WEAPON_POINT};
use promethee_import::moves::Moves;
use promethee_import::recognize::{self, Roles, Subject};
use promethee_import::{
    abilities, effects, fx, motion, owanimclip, owmap, owmdl, ramp, sounds, to_gltf,
};
use promethee_pack::{PackageKind, pack_glb};

const USAGE: &str = "usage :\n  promethee-import --kind hero --name <nom> --out <dossier resources> <modèle.owmdl>\n  promethee-import --kind map --name <nom> --out <dossier resources> <carte.owmap>\n  promethee-import --glb <sortie.glb> <modèle.owmdl | carte.owmap>\n  promethee-import --clips <dossier> [modèle.owmdl]\n  promethee-import --abilities <dossier de stu-dump>\n  promethee-import --range <carte dans resources/maps/> <dossier de stu-dump de la carte> [celui d'un robot]\noptions :\n  --logic <dossier>       export de stu-dump du héros : ses capacités vont dans le paquet\n  --roles <fichier.toml>  table des rôles de couleur par shader (défaut : celle livrée, data/base-color-roles.toml)";

/// Table des rôles de couleur (`--roles`, sinon celle livrée).
static ROLES: std::sync::OnceLock<promethee_import::owmat::ColorRoles> = std::sync::OnceLock::new();

fn roles() -> &'static promethee_import::owmat::ColorRoles {
    ROLES.get_or_init(promethee_import::owmat::ColorRoles::builtin)
}

/// Volumes de collision connus (`data/collision-volumes.toml`).
fn volumes() -> &'static promethee_import::volumes::Volumes {
    static VOLUMES: std::sync::OnceLock<promethee_import::volumes::Volumes> =
        std::sync::OnceLock::new();
    VOLUMES.get_or_init(promethee_import::volumes::Volumes::builtin)
}

/// Export de `stu-dump` du héros (`--logic`).
static LOGIC: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

enum Output {
    Package {
        kind: PackageKind,
        name: String,
        out: PathBuf,
    },
    Glb(PathBuf),
}

fn parse_args() -> Result<(Output, PathBuf), String> {
    let (mut kind, mut name, mut out, mut glb, mut input) = (None, None, None, None, None);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |flag: &str| args.next().ok_or(format!("{flag} attend une valeur"));
        match arg.as_str() {
            "--kind" => {
                kind = Some(
                    value("--kind")?
                        .parse::<PackageKind>()
                        .map_err(|e| e.to_string())?,
                )
            }
            "--name" => name = Some(value("--name")?),
            "--out" => out = Some(PathBuf::from(value("--out")?)),
            "--glb" => glb = Some(PathBuf::from(value("--glb")?)),
            "--roles" => {
                let path = PathBuf::from(value("--roles")?);
                let text = std::fs::read_to_string(&path)
                    .map_err(|e| format!("{} : {e}", path.display()))?;
                let roles = promethee_import::owmat::ColorRoles::parse(&text)
                    .map_err(|e| format!("{} : {e}", path.display()))?;
                ROLES
                    .set(roles)
                    .map_err(|_| "--roles donné deux fois".to_owned())?;
            }
            "--logic" => LOGIC
                .set(PathBuf::from(value("--logic")?))
                .map_err(|_| "--logic donné deux fois".to_owned())?,
            "-h" | "--help" => return Err(String::new()),
            other if other.starts_with('-') => return Err(format!("option inconnue : {other}")),
            other => {
                if input.replace(PathBuf::from(other)).is_some() {
                    return Err("un seul modèle à la fois".to_owned());
                }
            }
        }
    }
    let input = input.ok_or("modèle .owmdl ou carte .owmap manquant")?;
    let output = match (glb, kind, name, out) {
        (Some(path), None, None, None) => Output::Glb(path),
        (None, Some(kind), Some(name), Some(out)) => Output::Package { kind, name, out },
        _ => return Err("donner soit --glb, soit --kind, --name et --out".to_owned()),
    };
    Ok((output, input))
}

/// Décrit les animations d'un dossier et de ses sous-dossiers.
fn list_clips(folder: &std::path::Path, model: Option<&std::path::Path>) -> Result<(), String> {
    let model = model
        .map(|path| {
            let data = std::fs::read(path).map_err(|e| format!("{} : {e}", path.display()))?;
            owmdl::read(&data).map_err(|e| format!("{} : {e}", path.display()))
        })
        .transpose()?;
    let marks = model.as_ref().and_then(motion::Landmarks::find);
    if let Some(model) = &model {
        for point in &model.hardpoints {
            println!(
                "{} sur {} : {:.3} {:.3}",
                point.name, point.bone, point.position, point.rotation
            );
        }
    }
    let files = promethee_import::animations::files(folder);
    let mut unreadable = 0;
    for path in files.values() {
        let shown = path.strip_prefix(folder).unwrap_or(path).display();
        let clip = std::fs::read(path)
            .map_err(|e| e.to_string())
            .and_then(|data| owanimclip::read(&data).map_err(|e| e.to_string()));
        let clip = match clip {
            Ok(clip) => clip,
            Err(error) => {
                unreadable += 1;
                println!("{shown} : illisible, {error}");
                continue;
            }
        };
        println!(
            "{shown} : {:.2} s, {} images à {} i/s, {} os, écart de boucle {:.1}°",
            clip.duration(),
            clip.frames,
            clip.fps,
            clip.bones.len(),
            clip.loop_gap()
        );
        let Some(model) = &model else { continue };
        let known =
            |bone: &&owanimclip::BoneTracks| model.bones.iter().any(|b| b.name == bone.name);
        print!(
            "    {} os connus du modèle",
            clip.bones.iter().filter(known).count()
        );
        if let Some(marks) = &marks {
            let m = motion::Motion::of(model, &clip, marks);
            print!(
                ", vitesse {:.1} {:.1}, trajet {:.1}, bassin {:.2}, tête {:.2}, pieds {:.2}, mains {:.2} {:.2}, geste {:.2}",
                m.velocity.x,
                m.velocity.z,
                m.travel,
                m.pelvis,
                m.head,
                m.ground,
                m.hands[0],
                m.hands[1],
                m.gesture
            );
        }
        println!();
        for (name, place, turn, travel) in motion::attachments(model, &clip) {
            let ahead = turn * glam::Vec3::Z;
            println!("    {name} : en moyenne {place:.2}, avant {ahead:.2}, bouge de {travel:.2}");
        }
        let moving = motion::busiest(model, &clip);
        let shown: Vec<String> = moving
            .iter()
            .take(6)
            .map(|(name, angle)| format!("{name} {angle:.0}°"))
            .collect();
        println!("    os qui tournent le plus : {}", shown.join(", "));
    }
    println!("{} animation(s), {unreadable} illisible(s)", files.len());
    Ok(())
}

fn is_map(path: &std::path::Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("owmap"))
}

/// Lit une carte et les modèles qu'elle place, et la convertit.
/// Chemin de la géométrie de collision dans le paquet d'une carte.
const COLLISION_FILE: &str = "collision.bin";

fn import_map(input: &std::path::Path) -> Result<(Vec<u8>, Vec<u8>), String> {
    let data = std::fs::read(input).map_err(|e| format!("{} : {e}", input.display()))?;
    let mut map = owmap::read(&data).map_err(|e| format!("{} : {e}", input.display()))?;
    let base = input.parent().unwrap_or(std::path::Path::new("."));
    // Entités : leur modèle et son model look, placés comme les autres,
    // sauf celles que la table écarte (portes des salles d'apparition…).
    let excluded = promethee_import::owentity::Excluded::builtin();
    let mut set_aside = 0;
    for entity in std::mem::take(&mut map.entities) {
        let resolved = (!entity.model.split('/').any(|p| p == ".." || p.is_empty()))
            .then(|| std::fs::read(base.join(&entity.model)).ok())
            .flatten()
            .and_then(|bytes| promethee_import::owentity::read(&bytes).ok())
            .and_then(|read| promethee_import::owentity::resolve(&entity.model, &read));
        match resolved {
            Some((model, _)) if excluded.contains(&model) => set_aside += 1,
            Some((model, look)) => map.placements.push(owmap::Placement {
                model,
                material: look,
                ..entity
            }),
            None => map.skipped_entities += 1,
        }
    }
    if set_aside > 0 {
        println!(
            "  {set_aside} entité(s) écartée(s) par la table (portes animées…, voir data/excluded-entities.toml)"
        );
    }
    let mut assets = to_gltf::MapAssets::default();
    let mut unreadable = 0;
    let paths: std::collections::BTreeSet<&str> =
        map.placements.iter().map(|p| p.model.as_str()).collect();
    for relative in &paths {
        // Pas de sortie du dossier de la carte.
        if relative
            .split('/')
            .any(|part| part == ".." || part.is_empty())
        {
            unreadable += 1;
            continue;
        }
        let path = base.join(relative);
        match std::fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| owmdl::read(&bytes).map_err(|e| e.to_string()))
        {
            Ok(model) => {
                // Sous-parties volumes de collision (table) : invisibles.
                let parts: std::collections::HashMap<usize, u8> = (0..model.meshes.len())
                    .filter_map(|i| {
                        let rules = volumes().part_rules(relative, i);
                        (rules != 0).then_some((i, rules))
                    })
                    .collect();
                if !parts.is_empty() {
                    assets.part_volumes.insert((*relative).to_owned(), parts);
                }
                assets.models.insert((*relative).to_owned(), model);
            }
            Err(error) => {
                unreadable += 1;
                if unreadable <= 5 {
                    println!("  modèle ignoré : {} ({error})", path.display());
                }
            }
        }
    }
    let materials = read_materials(
        base,
        map.placements.iter().map(|p| p.material.as_str()),
        &mut assets,
    );
    // Textures de projection des lumières : `Textures/<GUID>.dds` à côté
    // de la carte (DataTool les nomme d'après les 48 bits bas du GUID).
    let mut missing_projections = std::collections::BTreeSet::new();
    for guid in map.lights.iter().flat_map(|l| l.projections) {
        if guid == 0 || assets.projections.contains_key(&guid) {
            continue;
        }
        let relative = format!("Textures/{:012X}.dds", guid & 0xFFFF_FFFF_FFFF);
        let checked = std::fs::read(base.join(&relative))
            .ok()
            .filter(|bytes| client_assets::texture::TextureData::from_dds(bytes).is_ok());
        match checked {
            Some(bytes) => {
                assets.textures.insert(relative.clone(), bytes);
                assets.projections.insert(guid, relative);
            }
            None => {
                missing_projections.insert(relative);
            }
        }
    }
    let (glb, report) = to_gltf::map_to_glb(&map, &assets);
    println!(
        "{} : carte « {} », {} modèle(s), {} placement(s)",
        input.display(),
        map.name,
        report.models,
        report.placements,
    );
    println!(
        "  matériaux : {} model look(s), {} matériau(x) lus, {} avec texture de couleur ; \
         {} texture(s) embarquée(s) ; {} partie(s) de modèle en couleur unie",
        materials.looks,
        materials.materials,
        report.materials,
        report.textures,
        report.untextured_parts
    );
    if materials.volumes > 0 {
        println!(
            "  volumes de collision : {} matériau(x) reconnu(s) (invisibles en jeu, gardés dans la collision avec leurs règles)",
            materials.volumes
        );
    }
    for problem in materials.problems.iter().take(5) {
        println!("  {problem}");
    }
    for line in materials.unknown_report() {
        println!("  {line}");
    }
    if materials.problems.len() > 5 {
        println!(
            "  … et {} autre(s) problème(s) de matériau",
            materials.problems.len() - 5
        );
    }
    if unreadable > 0 || report.missing > 0 {
        println!(
            "  {unreadable} modèle(s) absent(s) ou illisible(s), {} placement(s) ignoré(s)",
            report.missing
        );
    }
    if map.skipped_entities > 0 {
        println!(
            "  {} entité(s) (.owentity) sans modèle ou illisibles, ignorées",
            map.skipped_entities
        );
    }
    if !map.lights.is_empty() {
        let frustum = map
            .lights
            .iter()
            .filter(|l| l.kind == owmap::LightKind::Frustum)
            .count();
        let cones = map.lights.iter().filter(|l| l.fov > 0.0).count();
        println!(
            "  lumières : {} gardée(s), dont {frustum} projetée(s) (« frustum »), {cones} avec un cône, \
             {} avec texture de projection embarquée",
            report.lights, report.projected_lights
        );
        if !missing_projections.is_empty() {
            println!(
                "  textures de projection absentes ou illisibles : {}",
                missing_projections
                    .into_iter()
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }
    if report.occluded_materials > 0 {
        println!(
            "  occlusion ambiante : {} matériau(x) avec texture (BC4)",
            report.occluded_materials
        );
    }
    if report.relief_materials > 0 {
        println!(
            "  relief : {} matériau(x) avec texture de normales (BC5)",
            report.relief_materials
        );
    }
    if report.shiny_materials > 0 {
        println!(
            "  reflets : {} matériau(x) avec texture de surface (BC1)",
            report.shiny_materials
        );
    }
    if report.placements == 0 {
        return Err("aucun placement exploitable dans la carte".to_owned());
    }
    let collision = to_gltf::map_collision_without(&glb, &roles().ghosts)?;
    println!(
        "  collision : {} triangles, {} sommets, hiérarchie de profondeur {}",
        collision.triangles().len(),
        collision.vertices().len(),
        collision.depth()
    );
    Ok((glb, collision.to_bytes()))
}

/// Texture `relative` d'un matériau, si elle existe et a le format `format` :
/// son chemin et ses octets.
fn read_as(
    base: &std::path::Path,
    material: &str,
    relative: Option<&str>,
    format: client_assets::texture::Format,
) -> Option<(String, Vec<u8>)> {
    let path = locate(base, material, relative?)?;
    let bytes = std::fs::read(base.join(&path)).ok()?;
    client_assets::texture::TextureData::from_dds(&bytes)
        .is_ok_and(|texture| texture.format == format)
        .then_some((path, bytes))
}

/// Résout `relative`, écrit dans le fichier `from` (chemins relatifs à
/// `base`). Normalement relatif au dossier de `from` ; mais DataTool écrit
/// les chemins des model looks relatifs au fichier lui-même
/// (`Models/<m>/ModelLooks/<l>.owmat` → `..\..\Materials\…` désigne
/// `Models/<m>/Materials/…`). On garde la première lecture qui existe.
fn locate(base: &std::path::Path, from: &str, relative: &str) -> Option<String> {
    use promethee_import::owmat;
    let candidates = [
        owmat::join(owmat::parent(from), relative),
        owmat::join(from, relative),
    ];
    let mut candidates = candidates.into_iter().flatten();
    let first = candidates.next()?;
    if base.join(&first).is_file() {
        return Some(first);
    }
    candidates.find(|c| base.join(c).is_file()).or(Some(first))
}

/// Bilan de la lecture des matériaux d'une carte.
#[derive(Default)]
struct MaterialsRead {
    looks: usize,
    materials: usize,
    /// Matériaux de volumes de collision (surfaces invisibles).
    volumes: usize,
    problems: Vec<String>,
    /// Shaders sans rôle de couleur trouvé : nombre de matériaux, et les
    /// rôles de leurs textures avec leur format (pour compléter la table).
    unknown: std::collections::BTreeMap<u32, (usize, std::collections::BTreeMap<u32, String>)>,
}

impl MaterialsRead {
    /// Lignes du rapport des shaders sans couleur.
    fn unknown_report(&self) -> Vec<String> {
        self.unknown
            .iter()
            .map(|(shader, (count, roles))| {
                let roles: Vec<String> = roles
                    .iter()
                    .map(|(role, format)| format!("0x{role:08X} {format}"))
                    .collect();
                format!(
                    "shader 0x{shader:X} sans rôle de couleur connu ({count} matériau(x)) : {}",
                    roles.join(", ")
                )
            })
            .collect()
    }
}

/// Format et taille d'une texture DDS, pour le rapport.
fn describe_texture(path: &std::path::Path) -> String {
    match std::fs::read(path) {
        Ok(bytes) => match client_assets::texture::TextureData::from_dds(&bytes) {
            Ok(t) => format!("{:?} {}×{}", t.format, t.width, t.height),
            Err(e) => format!("({e})"),
        },
        Err(_) => "(absente)".to_owned(),
    }
}

/// Lit les model looks des placements, leurs matériaux et les textures de
/// couleur (DDS) que ceux-ci désignent. Un fichier absent ou illisible est
/// signalé ; la partie concernée sera en couleur unie.
fn read_materials<'a>(
    base: &std::path::Path,
    looks: impl IntoIterator<Item = &'a str>,
    assets: &mut to_gltf::MapAssets,
) -> MaterialsRead {
    use promethee_import::owmat::{self, Owmat};
    let mut bilan = MaterialsRead::default();
    let read = |relative: &str| -> Result<Owmat, String> {
        let path = base.join(relative);
        let bytes = std::fs::read(&path).map_err(|e| format!("{} : {e}", path.display()))?;
        owmat::read(&bytes).map_err(|e| format!("{} : {e}", path.display()))
    };
    let looks: std::collections::BTreeSet<&str> =
        looks.into_iter().filter(|look| !look.is_empty()).collect();
    let mut material_paths = std::collections::BTreeSet::new();
    for look_path in looks {
        match read(look_path) {
            Ok(Owmat::ModelLook(look)) => {
                bilan.looks += 1;
                let mut entries = std::collections::HashMap::new();
                for (key, relative) in look.materials {
                    if let Some(material) = locate(base, look_path, &relative) {
                        material_paths.insert(material.clone());
                        entries.insert(key, material);
                    }
                }
                assets.looks.insert(look_path.to_owned(), entries);
            }
            Ok(Owmat::Material(_)) => bilan
                .problems
                .push(format!("{look_path} : matériau au lieu d'un model look")),
            Err(error) => bilan.problems.push(format!("model look ignoré : {error}")),
        }
    }
    for material_path in material_paths {
        match read(&material_path) {
            Ok(Owmat::Material(material)) => {
                bilan.materials += 1;
                assets
                    .shaders
                    .insert(material_path.clone(), material.shader);
                match roles().blend(&material_path, material.shader) {
                    Some(Some(opacity)) => {
                        assets.translucent.insert(material_path.clone(), opacity);
                    }
                    Some(None) => {
                        assets.additive.insert(material_path.clone());
                    }
                    None => {}
                }
                if let Some((role, at)) = roles().tint(&material_path) {
                    let ramp = material
                        .textures
                        .iter()
                        .find(|(_, r)| *r == role)
                        .and_then(|(relative, _)| locate(base, &material_path, relative))
                        .and_then(|texture| std::fs::read(base.join(texture)).ok())
                        .and_then(|bytes| ramp::texel(&bytes, at).map(|[r, g, b, _]| [r, g, b]));
                    match ramp {
                        Some(tint) => {
                            assets.tints.insert(material_path.clone(), tint);
                        }
                        None => bilan.problems.push(format!(
                            "{material_path} : rampe de teinte {role:#010X} absente ou illisible"
                        )),
                    }
                }
                // Couleur : premier candidat présent (et sRGB si le shader
                // l'exige).
                // Rôle propre au matériau : lui seul, sans exigence sRGB.
                let own = roles().color(&material_path);
                let srgb_only = own.is_none() && roles().srgb.contains(&material.shader);
                let candidates = match own {
                    Some(role) => material
                        .textures
                        .iter()
                        .filter(|(_, r)| *r == role)
                        .map(|(path, _)| path.as_str())
                        .collect(),
                    None => material.base_color_candidates(roles()),
                };
                let Some(texture) = candidates
                    .into_iter()
                    .filter_map(|relative| locate(base, &material_path, relative))
                    .find(|texture| {
                        !srgb_only
                            || std::fs::read(base.join(texture)).ok().is_some_and(|bytes| {
                                client_assets::texture::TextureData::from_dds(&bytes)
                                    .is_ok_and(|t| t.format.is_srgb())
                            })
                    })
                else {
                    let entry = bilan.unknown.entry(material.shader).or_default();
                    entry.0 += 1;
                    for (relative, role) in &material.textures {
                        entry.1.entry(*role).or_insert_with(|| {
                            locate(base, &material_path, relative)
                                .map_or("(absente)".to_owned(), |t| describe_texture(&base.join(t)))
                        });
                    }
                    continue;
                };
                // Volume de collision (surface invisible en jeu) ?
                let rules = volumes().rules(&texture);
                if rules != 0 {
                    assets.volumes.insert(material_path.clone(), rules);
                    bilan.volumes += 1;
                }
                if !assets.textures.contains_key(&texture) {
                    let path = base.join(&texture);
                    let checked =
                        std::fs::read(&path)
                            .map_err(|e| e.to_string())
                            .and_then(|bytes| {
                                client_assets::texture::TextureData::from_dds(&bytes)
                                    .map(|_| bytes)
                                    .map_err(|e| e.to_string())
                            });
                    match checked {
                        Ok(bytes) => {
                            assets.textures.insert(texture.clone(), bytes);
                        }
                        Err(error) => {
                            bilan
                                .problems
                                .push(format!("texture ignorée : {} ({error})", path.display()));
                            continue;
                        }
                    }
                }
                // Masque d'opacité (décalques), si la table en prévoit un
                // pour ce shader et que le fichier a le format attendu.
                if let Some((relative, formats)) = material.opacity(roles())
                    && let Some(mask) = locate(base, &material_path, relative)
                {
                    let path = base.join(&mask);
                    let checked =
                        std::fs::read(&path)
                            .map_err(|e| e.to_string())
                            .and_then(|bytes| {
                                let texture = client_assets::texture::TextureData::from_dds(&bytes)
                                    .map_err(|e| e.to_string())?;
                                let found = format!("{:?}", texture.format);
                                if formats.is_empty() {
                                    return Ok((bytes, 0));
                                }
                                // BC1 et BC1 sRGB comptent pour « BC1 ».
                                let family = found.trim_end_matches("Srgb");
                                formats
                                    .iter()
                                    .find(|(wanted, _)| family.eq_ignore_ascii_case(wanted))
                                    .map(|(_, channel)| (bytes, *channel))
                                    .ok_or(format!("format {found}, hors de la table"))
                            });
                    match checked {
                        Ok((bytes, channel)) => {
                            assets.textures.insert(mask.clone(), bytes);
                            assets
                                .opacity
                                .insert(material_path.clone(), (mask, channel));
                        }
                        // Format différent : autre usage du rôle, pas un masque.
                        Err(error) if error.starts_with("format ") => {}
                        Err(error) => bilan
                            .problems
                            .push(format!("masque ignoré : {} ({error})", path.display())),
                    }
                }
                // Seconde couche de couleur (matériaux à deux couches).
                if let Some(relative) = material.layer(roles())
                    && let Some(layer) = locate(base, &material_path, relative)
                {
                    let path = base.join(&layer);
                    let loaded =
                        std::fs::read(&path)
                            .map_err(|e| e.to_string())
                            .and_then(|bytes| {
                                client_assets::texture::TextureData::from_dds(&bytes)
                                    .map(|_| bytes)
                                    .map_err(|e| e.to_string())
                            });
                    match loaded {
                        Ok(bytes) => {
                            assets.textures.insert(layer.clone(), bytes);
                            assets.layers.insert(material_path.clone(), layer);
                        }
                        Err(error) => bilan.problems.push(format!(
                            "seconde couche ignorée : {} ({error})",
                            path.display()
                        )),
                    }
                }
                // Occlusion ambiante : BC4 seulement (une valeur par pixel) ;
                // les BC1 sRGB 8 × 8 du même rôle sont des remplissages.
                if let Some((relative, uv_set)) = material.occlusion()
                    && let Some(occlusion) = locate(base, &material_path, relative)
                {
                    let loaded = std::fs::read(base.join(&occlusion)).ok().filter(|bytes| {
                        client_assets::texture::TextureData::from_dds(bytes)
                            .is_ok_and(|t| t.format == client_assets::texture::Format::Bc4)
                    });
                    if let Some(bytes) = loaded {
                        assets.textures.insert(occlusion.clone(), bytes);
                        assets
                            .occlusion
                            .insert(material_path.clone(), (occlusion, uv_set));
                    }
                }
                // Normales (BC5) et surface (BC1 linéaire) : les autres
                // formats de ces rôles sont des remplissages.
                use client_assets::texture::Format;
                if let Some((path, bytes)) =
                    read_as(base, &material_path, material.normals(), Format::Bc5)
                {
                    assets.textures.insert(path.clone(), bytes);
                    assets.normals.insert(material_path.clone(), path);
                }
                if let Some((path, bytes)) =
                    read_as(base, &material_path, material.surface(), Format::Bc1)
                {
                    assets.textures.insert(path.clone(), bytes);
                    assets.surfaces.insert(material_path.clone(), path);
                }
                assets.base_colors.insert(material_path, texture);
            }
            Ok(Owmat::ModelLook(_)) => bilan.problems.push(format!(
                "{material_path} : model look au lieu d'un matériau"
            )),
            Err(error) => bilan.problems.push(format!("matériau ignoré : {error}")),
        }
    }
    bilan
}

fn run(output: Output, input: PathBuf) -> Result<(), String> {
    if is_map(&input) {
        if let Output::Package { kind, .. } = &output
            && *kind != PackageKind::Map
        {
            return Err("une carte .owmap s'importe avec --kind map".to_owned());
        }
        let (glb, collision) = import_map(&input)?;
        let kind = client_assets::AssetKind::Collision;
        return write_output(
            output,
            glb,
            vec![(COLLISION_FILE.to_owned(), kind, collision)],
        );
    }
    let effects = effects::Table::builtin();
    let hero = effects.hero(&input);
    let gear = promethee_import::animations::gear(&input);
    // Le corps, les bras et l'arme se reconnaissent ensemble.
    let subject = |path: &PathBuf| Ok::<_, String>(Subject::read(path, read_model(path)?));
    let arms = gear.arms.as_ref().map(subject).transpose()?;
    let weapon = gear.weapon.as_ref().map(subject).transpose()?;
    let mut roles = recognize::hero(&subject(&input)?, arms.as_ref(), weapon.as_ref());
    // Ce que le jeu dit des capacités : réglages, et animations.
    let logic = LOGIC.get().map(|folder| {
        let logic = abilities::read(folder)?;
        let fx = fx::read(folder, &logic.graphs)?;
        Ok::<_, String>((logic.file, Moves::read(folder, logic.aliases)?, fx, folder))
    });
    let logic = logic.transpose()?;
    if let Some((_, moves, ..)) = &logic {
        moves.add(&input, &mut roles.body);
        for (path, roles) in [
            (&gear.arms, &mut roles.arms),
            (&gear.weapon, &mut roles.weapon),
        ] {
            if let Some(path) = path {
                moves.add(path, roles);
            }
        }
    }
    let none = Roles::new();
    let glb = convert(&input, None, &roles.body, None)?;
    // Un héros emporte son arme et ses bras à la première personne.
    let mut extra: Vec<(String, client_assets::AssetKind, Vec<u8>)> = Vec::new();
    if let Output::Package {
        kind: PackageKind::Hero,
        ..
    } = &output
    {
        match &logic {
            Some((file, _, fx, folder)) => {
                for line in abilities::report(file) {
                    println!("  {line}");
                }
                let json = file.to_json().map_err(|e| e.to_string())?;
                let kind = client_assets::AssetKind::Abilities;
                extra.push((promethee_kits::FILE.to_owned(), kind, json.into_bytes()));
                println!("  {} couche(s) d'effets de capacité", fx.images.len());
                for problem in &fx.problems {
                    println!("  {problem}");
                }
                let voice = sounds::read(folder, &roles)?;
                let names: Vec<_> = voice.file.sounds.keys().map(String::as_str).collect();
                let count = voice.recordings.len();
                println!("  sons : {} ({count} enregistrements)", names.join(", "));
                for problem in &voice.problems {
                    println!("  {problem}");
                }
                if count > 0 {
                    let json = voice.file.to_json()?;
                    let name = client_assets::sounds::FILE.to_owned();
                    let events = client_assets::AssetKind::AudioEvents;
                    extra.push((name, events, json.into_bytes()));
                    for (file, path) in &voice.recordings {
                        let bytes =
                            std::fs::read(path).map_err(|e| format!("{} : {e}", path.display()))?;
                        let file = format!("{}/{file}", client_assets::sounds::FOLDER);
                        extra.push((file, client_assets::AssetKind::Audio, bytes));
                    }
                }
                if !fx.images.is_empty() {
                    let json = fx.file.to_json()?;
                    let name = client_assets::fx::FILE.to_owned();
                    extra.push((name, kind, json.into_bytes()));
                    let kind = client_assets::AssetKind::Dds;
                    extra.extend(fx.images.iter().map(|(file, image)| {
                        let file = format!("{}/{file}", client_assets::fx::FOLDER);
                        (file, kind, image.clone())
                    }));
                }
            }
            None => println!(
                "sans --logic : capacités de Prométhée, pas celles du jeu (voir tooling/stu-dump)"
            ),
        }
        let rocket = hero.and_then(|hero| hero.rocket(&input));
        if let Some(hero) = hero {
            let (files, problems) = effects.textures(hero, &input, gear.weapon.as_deref());
            println!("{} texture(s) d'effets et d'écrans", files.len());
            let kind = client_assets::AssetKind::Dds;
            extra.extend(files.into_iter().map(|(file, bytes)| (file, kind, bytes)));
            for problem in problems {
                println!("  {problem}");
            }
        }
        let hands = roles.hands.as_ref();
        for (file, path, roles, hands) in [
            (
                client_assets::model::WEAPON_FILE,
                gear.weapon,
                &roles.weapon,
                hands,
            ),
            (
                client_assets::model::ARMS_FILE,
                gear.arms,
                &roles.arms,
                None,
            ),
            (client_assets::model::ROCKET_FILE, rocket, &none, None),
        ] {
            match path {
                Some(path) => {
                    let glb = convert(&path, hero, roles, hands)?;
                    extra.push((file.to_owned(), client_assets::AssetKind::Gltf, glb));
                }
                None => println!("{file} : pas trouvé dans les entités exportées"),
            }
        }
    }
    write_output(output, glb, extra)
}

fn read_model(path: &std::path::Path) -> Result<owmdl::Model, String> {
    let data = std::fs::read(path).map_err(|e| format!("{} : {e}", path.display()))?;
    owmdl::read(&data).map_err(|e| format!("{} : {e}", path.display()))
}

/// Convertit un modèle, avec ses matériaux et ses animations, en glTF.
/// `hero` : le héros dont c'est l'arme, pour reconnaître ses écrans ; `roles` :
/// ses animations ; `hands` : les bras qui tiennent cette arme.
fn convert(
    input: &std::path::Path,
    hero: Option<&effects::Hero>,
    roles: &Roles,
    hands: Option<&(owmdl::Model, owanimclip::Clip)>,
) -> Result<Vec<u8>, String> {
    let model = read_model(input)?;
    // Model look du modèle (`ModelLooks/<l>.owmat`, relatif au .owmdl) :
    // matériaux et textures de couleur, s'ils ont été exportés.
    let base = input.parent().unwrap_or(std::path::Path::new("."));
    let look = owmap::normalize_path(&model.model_look);
    let mut assets = to_gltf::MapAssets::default();
    let materials = read_materials(base, [look.as_str()], &mut assets);
    let entries = assets.looks.get(&look).cloned().unwrap_or_default();
    let mut animations = Table::builtin().load(input, roles);
    for path in entries.values() {
        if let Some(name) = hero.and_then(|hero| hero.screen(path)) {
            assets.screens.insert(path.clone(), name.to_owned());
        }
    }
    if let Some(hands) = hands {
        for (name, clip) in &mut animations.clips {
            let point = match name.as_str() {
                "reload" => WEAPON_POINT,
                "reload_left" => LEFT_POINT,
                _ => continue,
            };
            recognize::in_hand(&model, clip, hands, point);
        }
    }
    let (mut fitted, mut held) = (Vec::new(), Vec::new());
    if let Some(marks) = motion::Landmarks::find(&model) {
        let idle = animations.clips.iter().find(|(name, _)| name == "idle");
        let idle = idle.map(|(_, idle)| idle.clone());
        let runs = animations.clips.iter();
        let runs = runs.filter(|(name, _)| name.starts_with("run_"));
        let runs: Vec<_> = runs.cloned().collect();
        for (name, clip) in &mut animations.clips {
            let way = name.strip_prefix("crouch_").map(|way| format!("run_{way}"));
            let run = way.and_then(|way| runs.iter().find(|(name, _)| *name == way));
            // Propres au héros, et leurs jambes s'étirent exprès.
            if name.contains("jump") || name.contains("fall") {
                if let Some(idle) = &idle {
                    motion::settle(&model, clip, &marks, idle);
                }
                continue;
            }
            if motion::fit(&model, clip, &marks) {
                fitted.push(name.clone());
            }
            if let Some((_, run)) = run
                && motion::hold(&model, clip, &marks, run)
            {
                held.push(name.clone());
            }
        }
    }
    let idle = animations.clips.iter().find(|(name, _)| name == "idle");
    if let Some((_, idle)) = idle.cloned() {
        let layers = animations.layers.iter();
        let over = layers.map(|(name, clip)| (name.clone(), motion::over(&model, &idle, clip)));
        animations.clips.extend(over);
    }
    let (glb, report) = to_gltf::to_glb_with(&model, &assets, &entries, &animations.clips);

    println!(
        "{} : {} os, {} maillage(s), {} matériau(x), {} texture(s) de couleur embarquée(s)",
        input.display(),
        model.bones.len(),
        model.meshes.len(),
        report.materials,
        report.textures,
    );
    println!(
        "  {} animation(s) embarquée(s) : {}",
        animations.clips.len(),
        animations.chosen.join(", ")
    );
    if !fitted.is_empty() {
        println!("  adaptées à la taille du modèle : {}", fitted.join(", "));
    }
    if !held.is_empty() {
        println!("  buste repris de la course : {}", held.join(", "));
    }
    for problem in &animations.problems {
        println!("  {problem}");
    }
    if look.is_empty() {
        println!("  pas de model look dans le .owmdl : matériaux provisoires");
    } else if materials.looks == 0 {
        println!("  model look {look} introuvable : matériaux provisoires");
    }
    for problem in materials.problems.iter().take(5) {
        println!("  {problem}");
    }
    for line in materials.unknown_report() {
        println!("  {line}");
    }
    if report.vertices_with_dropped_influences > 0 {
        println!(
            "  {} sommet(s) avaient plus de 4 influences : les 4 plus fortes sont gardées",
            report.vertices_with_dropped_influences
        );
    }
    if report.hardpoints_skipped > 0 {
        println!(
            "  {} point(s) d'attache sans os connu",
            report.hardpoints_skipped
        );
    }
    if report.meshes_with_colors_skipped > 0 {
        println!("  seconde série de couleurs de sommets pas exportée");
    }
    Ok(glb)
}

/// Écrit le modèle et les fichiers qui l'accompagnent (nom, genre, contenu).
fn write_output(
    output: Output,
    glb: Vec<u8>,
    extra: Vec<(String, client_assets::AssetKind, Vec<u8>)>,
) -> Result<(), String> {
    match output {
        Output::Glb(path) => {
            std::fs::write(&path, glb).map_err(|e| format!("{} : {e}", path.display()))?;
            println!("glTF écrit : {}", path.display());
        }
        Output::Package { kind, name, out } => {
            let mut package = pack_glb(kind, &name, glb).map_err(|e| e.to_string())?;
            for (file, kind, bytes) in extra {
                // Côté « client » : même la collision, pour la prédiction.
                package
                    .add_file(&file, kind, client_assets::Side::Client, bytes)
                    .map_err(|e| e.to_string())?;
            }
            let dir = package.write(&out).map_err(|e| e.to_string())?;
            println!(
                "paquet {} écrit dans {}",
                package.manifest.name,
                dir.display()
            );
            println!("  {}", package.summary);
        }
    }
    Ok(())
}

/// Écrit les robots et le départ d'une carte déjà installée dans `folder`.
fn write_range(
    folder: &std::path::Path,
    map: &std::path::Path,
    robot: Option<&std::path::Path>,
) -> Result<(), String> {
    if !folder.join(COLLISION_FILE).is_file() {
        return Err(format!(
            "{} n'est pas une carte installée",
            folder.display()
        ));
    }
    let range = promethee_import::range::read(map, robot)?;
    println!(
        "{} robot(s), départ : {:?}, arme : {:?}",
        range.robots.len(),
        range.start,
        range.arms
    );
    let path = folder.join(promethee_kits::range::FILE);
    let text = range.to_json().map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("{} : {e}", path.display()))
}

fn main() -> ExitCode {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    if let [flag, folder, model @ ..] = args.as_slice()
        && flag.as_os_str() == "--clips"
        && model.len() <= 1
    {
        return match list_clips(folder, model.first().map(PathBuf::as_path)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("promethee-import : {message}");
                ExitCode::FAILURE
            }
        };
    }
    if let [flag, folder] = args.as_slice()
        && flag.as_os_str() == "--abilities"
    {
        return match abilities::read(folder) {
            Ok(logic) => {
                for line in abilities::report(&logic.file) {
                    println!("{line}");
                }
                ExitCode::SUCCESS
            }
            Err(message) => {
                eprintln!("promethee-import : {message}");
                ExitCode::FAILURE
            }
        };
    }
    if let [flag, folder, map, robot @ ..] = args.as_slice()
        && flag.as_os_str() == "--range"
        && robot.len() <= 1
    {
        return match write_range(folder, map, robot.first().map(PathBuf::as_path)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("promethee-import : {message}");
                ExitCode::FAILURE
            }
        };
    }
    let (output, input) = match parse_args() {
        Ok(parsed) => parsed,
        Err(message) => {
            if !message.is_empty() {
                eprintln!("promethee-import : {message}");
            }
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(output, input) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("promethee-import : {message}");
            ExitCode::FAILURE
        }
    }
}
