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
    loop {
        match bouchon.steps.recv_timeout(Duration::from_secs(1)) {
            Ok(step) => println!("{}", describe(&step)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return ExitCode::SUCCESS,
        }
    }
}
