// SPDX-License-Identifier: MIT
//! `promethee-import` : convertit un export DataTool en paquet Prométhée.
//!
//! ```text
//! promethee-import --kind hero --name <nom> --out <dossier resources> <modèle.owmdl>
//! promethee-import --kind map --name <nom> --out <dossier resources> <carte.owmap>
//! promethee-import --glb <sortie.glb> <modèle.owmdl | carte.owmap>
//! ```
//!
//! Une carte (`.owmap`) est lue avec les modèles qu'elle place : DataTool les
//! range à côté d'elle (`Models/<nom>/<n>.owmdl`). Chaque modèle distinct
//! devient un maillage glTF, chaque placement un nœud (instances).
//!
//! La première forme passe le glTF produit à `promethee-pack` et écrit le
//! paquet dans `<dossier resources>/<heroes|maps>/<nom>/`. La seconde écrit
//! seulement le `.glb`, pour l'inspecter dans un visualiseur.

use std::path::PathBuf;
use std::process::ExitCode;

use promethee_import::{owmap, owmdl, to_gltf};
use promethee_pack::{PackageKind, pack_glb};

const USAGE: &str = "usage :\n  promethee-import --kind hero --name <nom> --out <dossier resources> <modèle.owmdl>\n  promethee-import --kind map --name <nom> --out <dossier resources> <carte.owmap>\n  promethee-import --glb <sortie.glb> <modèle.owmdl | carte.owmap>";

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

fn is_map(path: &std::path::Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("owmap"))
}

/// Lit une carte et les modèles qu'elle place, et la convertit.
fn import_map(input: &std::path::Path) -> Result<Vec<u8>, String> {
    let data = std::fs::read(input).map_err(|e| format!("{} : {e}", input.display()))?;
    let map = owmap::read(&data).map_err(|e| format!("{} : {e}", input.display()))?;
    let base = input.parent().unwrap_or(std::path::Path::new("."));
    let mut models = std::collections::HashMap::new();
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
                models.insert((*relative).to_owned(), model);
            }
            Err(error) => {
                unreadable += 1;
                if unreadable <= 5 {
                    println!("  modèle ignoré : {} ({error})", path.display());
                }
            }
        }
    }
    let (glb, report) = to_gltf::map_to_glb(&map, &models);
    println!(
        "{} : carte « {} », {} modèle(s), {} placement(s), {} matériau(x) provisoire(s)",
        input.display(),
        map.name,
        report.models,
        report.placements,
        report.materials
    );
    if unreadable > 0 || report.missing > 0 {
        println!(
            "  {unreadable} modèle(s) absent(s) ou illisible(s), {} placement(s) ignoré(s)",
            report.missing
        );
    }
    if map.skipped_entities > 0 {
        println!(
            "  {} entité(s) (.owentity) pas encore prises en charge",
            map.skipped_entities
        );
    }
    if map.lights > 0 {
        println!("  {} lumière(s) ignorée(s)", map.lights);
    }
    if report.placements == 0 {
        return Err("aucun placement exploitable dans la carte".to_owned());
    }
    Ok(glb)
}

fn run(output: Output, input: PathBuf) -> Result<(), String> {
    if is_map(&input) {
        if let Output::Package { kind, .. } = &output
            && *kind != PackageKind::Map
        {
            return Err("une carte .owmap s'importe avec --kind map".to_owned());
        }
        let glb = import_map(&input)?;
        return write_output(output, glb);
    }
    let data = std::fs::read(&input).map_err(|e| format!("{} : {e}", input.display()))?;
    let model = owmdl::read(&data).map_err(|e| format!("{} : {e}", input.display()))?;
    let (glb, report) = to_gltf::to_glb(&model);

    println!(
        "{} : {} os, {} maillage(s), {} matériau(x) provisoire(s)",
        input.display(),
        model.bones.len(),
        model.meshes.len(),
        report.materials
    );
    if report.vertices_with_dropped_influences > 0 {
        println!(
            "  {} sommet(s) avaient plus de 4 influences : les 4 plus fortes sont gardées",
            report.vertices_with_dropped_influences
        );
    }
    if report.hardpoints_skipped > 0 {
        println!(
            "  {} point(s) d'attache pas encore exportés",
            report.hardpoints_skipped
        );
    }
    if report.meshes_with_colors_skipped > 0 {
        println!("  couleurs de sommets pas encore exportées");
    }
    write_output(output, glb)
}

fn write_output(output: Output, glb: Vec<u8>) -> Result<(), String> {
    match output {
        Output::Glb(path) => {
            std::fs::write(&path, glb).map_err(|e| format!("{} : {e}", path.display()))?;
            println!("glTF écrit : {}", path.display());
        }
        Output::Package { kind, name, out } => {
            let package = pack_glb(kind, &name, glb).map_err(|e| e.to_string())?;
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

fn main() -> ExitCode {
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
