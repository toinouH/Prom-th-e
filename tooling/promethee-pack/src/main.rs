// SPDX-License-Identifier: MIT
//! `promethee-pack` : empaquette un modèle glTF pour Prométhée.
//!
//! ```text
//! promethee-pack --kind hero|map --name <nom> --out <dossier resources> <modèle.glb>
//! ```
//!
//! Le paquet est écrit dans `<dossier resources>/<heroes|maps>/<nom>/`.

use std::path::PathBuf;
use std::process::ExitCode;

use promethee_pack::{PackageKind, pack_glb};

const USAGE: &str =
    "usage : promethee-pack --kind hero|map --name <nom> --out <dossier resources> <modèle.glb>";

struct Args {
    kind: PackageKind,
    name: String,
    out: PathBuf,
    input: PathBuf,
}

fn parse_args() -> Result<Args, String> {
    let mut kind = None;
    let mut name = None;
    let mut out = None;
    let mut input = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |flag: &str| args.next().ok_or(format!("{flag} attend une valeur"));
        match arg.as_str() {
            "--kind" => kind = Some(value("--kind")?.parse().map_err(|e| format!("{e}"))?),
            "--name" => name = Some(value("--name")?),
            "--out" => out = Some(PathBuf::from(value("--out")?)),
            "-h" | "--help" => return Err(String::new()),
            other if other.starts_with('-') => return Err(format!("option inconnue : {other}")),
            other => {
                if input.replace(PathBuf::from(other)).is_some() {
                    return Err("un seul modèle à la fois".to_owned());
                }
            }
        }
    }
    Ok(Args {
        kind: kind.ok_or("--kind manquant")?,
        name: name.ok_or("--name manquant")?,
        out: out.ok_or("--out manquant")?,
        input: input.ok_or("modèle .glb manquant")?,
    })
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(message) => {
            if !message.is_empty() {
                eprintln!("promethee-pack : {message}");
            }
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let result = std::fs::read(&args.input)
        .map_err(|error| format!("{} : {error}", args.input.display()))
        .and_then(|glb| pack_glb(args.kind, &args.name, glb).map_err(|e| e.to_string()))
        .and_then(|package| {
            let dir = package.write(&args.out).map_err(|e| e.to_string())?;
            Ok((package, dir))
        });
    match result {
        Ok((package, dir)) => {
            println!(
                "paquet {} écrit dans {}",
                package.manifest.name,
                dir.display()
            );
            println!("  {}", package.summary);
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("promethee-pack : {}", message);
            ExitCode::FAILURE
        }
    }
}
