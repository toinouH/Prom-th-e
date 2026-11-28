// SPDX-License-Identifier: MIT
//! `promethee-import` : convertit un export DataTool en paquet Prométhée.
//!
//! ```text
//! promethee-import --kind hero|map --name <nom> --out <dossier resources> <modèle.owmdl>
//! promethee-import --glb <sortie.glb> <modèle.owmdl>
//! ```
//!
//! La première forme passe le glTF produit à `promethee-pack` et écrit le
//! paquet dans `<dossier resources>/<heroes|maps>/<nom>/`. La seconde écrit
//! seulement le `.glb`, pour l'inspecter dans un visualiseur.

use std::path::PathBuf;
use std::process::ExitCode;

use promethee_import::{owmdl, to_gltf};
use promethee_pack::{PackageKind, pack_glb};

const USAGE: &str = "usage :\n  promethee-import --kind hero|map --name <nom> --out <dossier resources> <modèle.owmdl>\n  promethee-import --glb <sortie.glb> <modèle.owmdl>";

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
    let input = input.ok_or("modèle .owmdl manquant")?;
    let output = match (glb, kind, name, out) {
        (Some(path), None, None, None) => Output::Glb(path),
        (None, Some(kind), Some(name), Some(out)) => Output::Package { kind, name, out },
        _ => return Err("donner soit --glb, soit --kind, --name et --out".to_owned()),
    };
    Ok((output, input))
}

fn run(output: Output, input: PathBuf) -> Result<(), String> {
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
