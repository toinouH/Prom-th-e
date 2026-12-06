// SPDX-License-Identifier: MIT
//! `orpheus-bouchon` : serveur bouchon à lancer à côté de Prométhée.
//!
//! ```sh
//! orpheus-bouchon [--bind 0.0.0.0] [--lobby-port 3724] [--game-port 3730]
//!                 [--public-host <hôte>] [--map <guid hexadécimal>]
//! promethee --connect 127.0.0.1 --runtime runtime-bouchon
//! ```

use std::net::IpAddr;
use std::process::ExitCode;
use std::time::Duration;

use orpheus_bouchon::{Bouchon, Config, Step};

const USAGE: &str = "\
usage : orpheus-bouchon [options]

Serveur ORPHEUS bouchon (cleanroom) : lobby, Practice Range et lien UDP, sans
données du jeu. Le client doit utiliser le runtime du bouchon :
  promethee --connect 127.0.0.1 --runtime runtime-bouchon

options :
  --bind <ip>           adresse d'écoute (défaut 0.0.0.0)
  --lobby-port <port>   port TCP du lobby (défaut 3724)
  --game-port <port>    port UDP de la partie (défaut 3730)
  --public-host <hôte>  adresse de partie donnée aux clients (défaut : celle
                        par laquelle ils ont joint le lobby)
  --map <guid>          map annoncée, en hexadécimal (défaut 0800000000000001)
  --tick-hz <hz>        pas de simulation annoncé (défaut 62.5, comme la 1.74)
  --bots <n>            bots qui tournent en cercle (défaut 1, 0 = aucun)
  --bot-hero <nom>      héros des bots (défaut mannequin)
  --collision <fichier> géométrie de collision de la carte (collision.bin de
                        son paquet, ex. resources/maps/practice-range/) : les
                        joueurs y sont simulés ; défaut : sol plat. Le client
                        doit afficher la même carte (--map)
  -h, --help            affiche cette aide";

fn parse() -> Result<Option<Config>, String> {
    let mut config = Config::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |flag: &str| args.next().ok_or(format!("{flag} attend une valeur"));
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--bind" => {
                config.bind = value("--bind")?
                    .parse::<IpAddr>()
                    .map_err(|e| format!("--bind : {e}"))?;
            }
            "--lobby-port" => {
                config.lobby_port = value("--lobby-port")?
                    .parse()
                    .map_err(|e| format!("--lobby-port : {e}"))?;
            }
            "--game-port" => {
                config.game_port = value("--game-port")?
                    .parse()
                    .map_err(|e| format!("--game-port : {e}"))?;
            }
            "--public-host" => config.public_host = Some(value("--public-host")?),
            "--map" => {
                let text = value("--map")?;
                config.map = u64::from_str_radix(text.trim_start_matches("0x"), 16)
                    .map_err(|e| format!("--map : {e}"))?;
            }
            "--tick-hz" => {
                let hz: f64 = value("--tick-hz")?
                    .parse()
                    .map_err(|e| format!("--tick-hz : {e}"))?;
                if !(10.0..=1000.0).contains(&hz) {
                    return Err("--tick-hz : entre 10 et 1000".into());
                }
                config.tick = Duration::from_secs_f64(1.0 / hz);
            }
            "--bots" => {
                config.bots = value("--bots")?
                    .parse()
                    .map_err(|e| format!("--bots : {e}"))?;
            }
            "--bot-hero" => config.bot_hero = value("--bot-hero")?,
            "--collision" => {
                let path = value("--collision")?;
                let bytes = std::fs::read(&path).map_err(|e| format!("{path} : {e}"))?;
                let mesh = promethee_sim::collision::CollisionMesh::from_bytes(&bytes)
                    .map_err(|e| format!("{path} : {e}"))?;
                config.collision = Some(std::sync::Arc::new(mesh));
            }
            other => return Err(format!("option inconnue : {other}")),
        }
    }
    Ok(Some(config))
}

fn describe(step: &Step) -> String {
    match step {
        Step::LobbyConnected { peer } => format!("lobby : {peer} connecté (poignée de main faite)"),
        Step::LoggedIn { peer, name } => format!("lobby : {peer} connecté sous « {name} »"),
        Step::PracticeRequested { peer } => format!("lobby : {peer} demande une Practice Range"),
        Step::HandoffSent {
            connection,
            host,
            port,
        } => format!("lobby : billet n° {connection} → partie sur {host}:{port}"),
        Step::GameOpened {
            connection,
            peer,
            name,
        } => format!(
            "partie n° {connection} : lien ouvert avec {name} ({peer}), chargement de map envoyé"
        ),
        Step::MapLoaded { connection } => {
            format!("partie n° {connection} : map chargée par le client, entrée en jeu")
        }
        Step::GameClosed { connection, reason } => {
            format!("partie n° {connection} : fermée ({reason})")
        }
        Step::LobbyClosed { peer, reason } => format!("lobby : {peer} parti ({reason})"),
    }
}

fn main() -> ExitCode {
    let config = match parse() {
        Ok(Some(config)) => config,
        Ok(None) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("orpheus-bouchon : {error}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let (tick, bots, bot_hero) = (config.tick, config.bots, config.bot_hero.clone());
    match &config.collision {
        Some(mesh) => println!(
            "orpheus-bouchon : collision de {} triangles (empreinte {:016X}), apparition à {}",
            mesh.triangles().len(),
            config.collision_checksum(),
            config
                .floor(0.0, 0.0)
                .map_or("? (pas de sol sous l'origine)".to_owned(), |y| format!(
                    "{y:.2} m"
                ))
        ),
        None => println!("orpheus-bouchon : sol plat (pas de --collision)"),
    }
    let bouchon = match Bouchon::start(config) {
        Ok(bouchon) => bouchon,
        Err(error) => {
            eprintln!("orpheus-bouchon : démarrage impossible : {error}");
            return ExitCode::FAILURE;
        }
    };
    println!(
        "orpheus-bouchon : lobby sur {} (TCP), partie sur {} (UDP). Ctrl+C pour arrêter.",
        bouchon.lobby, bouchon.game
    );
    println!(
        "orpheus-bouchon : pas de {:.1} ms ({:.1} Hz), {} bot(s) « {} »",
        tick.as_secs_f64() * 1000.0,
        1.0 / tick.as_secs_f64(),
        bots,
        bot_hero
    );
    loop {
        match bouchon.steps.recv_timeout(Duration::from_secs(1)) {
            Ok(step) => println!("{}", describe(&step)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return ExitCode::SUCCESS,
        }
    }
}
