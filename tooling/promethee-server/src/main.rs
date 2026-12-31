// SPDX-License-Identifier: MIT
//! `promethee-server` : serveur de partie de Prométhée (protocole natif).

use std::process::ExitCode;
use std::time::Duration;

use promethee_kits::range::RangeFile;
use promethee_server::{Config, Event, Server};

const USAGE: &str = "\
promethee-server : serveur de Prométhée (protocole natif, UDP)

Usage : promethee-server [options]

  --bind <ip>              adresse d'écoute (défaut 0.0.0.0)
  --port <port>            port UDP (défaut 7777)
  --map <nom>              carte annoncée aux clients (dossier resources/maps/<nom>/) ;
                           sa collision est lue dans resources/maps/<nom>/collision.bin
                           si --collision n'est pas donné
  --resources <dossier>    dossier du contenu (défaut : resources à côté du serveur)
  --collision <fichier>    géométrie de collision (collision.bin) ; sans carte : sol plat
  --tick-hz <hz>           pas de simulation (défaut 62,5)
  --max-players <n>        joueurs au plus (défaut 16)
  --bots <n>               robots d'entraînement (défaut 6, au plus 64), quand la
                           carte ne dit pas où sont les siens (range.json)

Aucune donnée d'Overwatch n'est livrée : la carte et les capacités des héros
(resources/heroes/<nom>/abilities.json) viennent de l'export de celui qui héberge.
Les joueurs doivent avoir les mêmes.";

fn parse() -> Result<Option<Config>, String> {
    let mut config = Config {
        bots: 6,
        ..Config::default()
    };
    let mut resources: Option<std::path::PathBuf> = None;
    let mut collision: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().ok_or(format!("{name} : valeur manquante"));
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--bind" => {
                config.bind = value("--bind")?
                    .parse()
                    .map_err(|e| format!("--bind : {e}"))?;
            }
            "--port" => {
                config.port = value("--port")?
                    .parse()
                    .map_err(|e| format!("--port : {e}"))?;
            }
            "--map" => config.map = value("--map")?,
            "--resources" => resources = Some(value("--resources")?.into()),
            "--collision" => collision = Some(value("--collision")?),
            "--tick-hz" => {
                let hz: f64 = value("--tick-hz")?
                    .parse()
                    .map_err(|e| format!("--tick-hz : {e}"))?;
                if !(10.0..=1000.0).contains(&hz) {
                    return Err("--tick-hz : entre 10 et 1000".into());
                }
                config.tick = Duration::from_secs_f64(1.0 / hz);
            }
            "--max-players" => {
                config.max_players = value("--max-players")?
                    .parse()
                    .map_err(|e| format!("--max-players : {e}"))?;
            }
            "--bots" => {
                config.bots = value("--bots")?
                    .parse()
                    .map_err(|e| format!("--bots : {e}"))?;
            }
            other => return Err(format!("option inconnue : {other}")),
        }
    }
    let base = resources.unwrap_or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join("resources")))
            .unwrap_or_else(|| "resources".into())
    });
    config.heroes = Some(base.join("heroes"));
    if !config.map.is_empty() {
        let folder = base.join("maps").join(&config.map);
        config.range = RangeFile::load(&folder).map_err(|e| format!("range.json : {e}"))?;
    }
    let path = match collision {
        Some(path) => Some(std::path::PathBuf::from(path)),
        None if !config.map.is_empty() => {
            let path = base.join("maps").join(&config.map).join("collision.bin");
            path.is_file().then_some(path)
        }
        None => None,
    };
    if let Some(path) = path {
        let bytes = std::fs::read(&path).map_err(|e| format!("{} : {e}", path.display()))?;
        let mesh = promethee_sim::collision::CollisionMesh::from_bytes(&bytes)
            .map_err(|e| format!("{} : {e}", path.display()))?;
        config.collision = Some(std::sync::Arc::new(mesh));
    }
    Ok(Some(config))
}

fn main() -> ExitCode {
    let config = match parse() {
        Ok(Some(config)) => config,
        Ok(None) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("promethee-server : {error}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match &config.collision {
        Some(mesh) => println!(
            "promethee-server : carte « {} », collision de {} triangles (empreinte {:016X})",
            config.map,
            mesh.triangles().len(),
            config.collision_checksum()
        ),
        None if config.map.is_empty() => println!("promethee-server : sans carte, sol plat"),
        None => println!(
            "promethee-server : carte « {} » sans collision.bin trouvé, sol plat",
            config.map
        ),
    }
    let tick = config.tick;
    let server = match Server::start(config) {
        Ok(server) => server,
        Err(error) => {
            eprintln!("promethee-server : {error}");
            return ExitCode::FAILURE;
        }
    };
    println!(
        "promethee-server : en écoute sur {} (UDP), pas de {:.1} ms ; Ctrl+C pour arrêter",
        server.address,
        tick.as_secs_f64() * 1000.0
    );
    for event in server.events.iter() {
        match event {
            Event::Joined {
                id,
                address,
                name,
                hero,
            } => println!("joueur {id} « {name} » ({address}) entre avec {hero}"),
            Event::Problem(problem) => println!("{problem}"),
            Event::Refused { address, reason } => println!("{address} refusé : {reason}"),
            Event::Left { id, name, reason } => println!("joueur {id} « {name} » parti : {reason}"),
        }
    }
    ExitCode::SUCCESS
}
