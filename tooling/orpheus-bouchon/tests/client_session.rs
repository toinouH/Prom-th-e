// SPDX-License-Identifier: MIT
//! Le client de Prométhée (`client-net`) fait tout le parcours contre le bouchon,
//! avec le runtime synthétique du bouchon : aucune donnée du jeu.

use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use client_net::game::{Appearance, GameEvent};
use client_net::orpheus::session::{self, NetEvent, SessionConfig};
use orpheus_bouchon::{BOT_RADIUS, Bouchon, Config, DEFAULT_MAP, FRAME, Step};

fn runtime() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("runtime")
}

fn start() -> Bouchon {
    Bouchon::start(Config {
        bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
        lobby_port: 0,
        game_port: 0,
        ..Config::default()
    })
    .expect("bouchon")
}

#[test]
fn client_reaches_the_game_and_measures_ping() {
    let mut bouchon = start();
    let mut client = session::spawn(SessionConfig {
        lobby: bouchon.lobby.to_string(),
        name: "Testeur".into(),
        runtime: runtime(),
        hero: "mannequin".into(),
    });

    let mut events = Vec::new();
    let mut reports = Vec::new();
    // Trois bilans (15 s) : sous Windows, la régression de la socket du lobby
    // (délais de lecture, erreur 997) n'apparaissait qu'au bout de 10 à 20 s.
    let deadline = Instant::now() + Duration::from_secs(40);
    while reports.len() < 3 {
        assert!(
            Instant::now() < deadline,
            "événements : {events:?}, bilans : {reports:?}"
        );
        match client.events.recv_timeout(Duration::from_millis(100)) {
            Ok(NetEvent::Ended { error }) => {
                panic!("session terminée : {error:?} après {events:?}")
            }
            Ok(report @ NetEvent::Frames { .. }) => reports.push(report),
            Ok(event) => events.push(event),
            Err(_) => {}
        }
    }
    for report in &reports {
        let NetEvent::Frames {
            count,
            world_bytes,
            rtt_ms,
            unacknowledged,
            ..
        } = report
        else {
            unreachable!()
        };
        // 62,5 Hz pendant au moins 5 s (marge pour une machine de CI chargée).
        assert!(*count > 150, "{count} frames seulement : {reports:?}");
        assert_eq!(*world_bytes, 0, "monde synthétique non reconnu");
        assert!(rtt_ms.is_some_and(|ms| ms < 250), "ping : {reports:?}");
        assert!(unacknowledged.is_empty(), "non acquittés : {reports:?}");
    }
    let NetEvent::Frames { messages, .. } = &reports[0] else {
        unreachable!()
    };
    assert!(
        messages.iter().any(|&(id, _)| id == 20306),
        "pas de pong : {messages:?}"
    );

    assert!(events.contains(&NetEvent::LoggedIn {
        battle_tag: Some("Testeur#1001".into())
    }));
    assert!(events.contains(&NetEvent::LoadMap { map: DEFAULT_MAP }));
    assert!(
        events.contains(&NetEvent::FirstMessage { id: 20302 }),
        "{events:?}"
    );

    // Modèle interne : pas de simulation, map, bot apparu puis déplacé sur son cercle.
    let game: Vec<&GameEvent> = events
        .iter()
        .filter_map(|event| match event {
            NetEvent::Game(game) => Some(game),
            _ => None,
        })
        .collect();
    assert!(game.contains(&&GameEvent::SimulationRate { tick: FRAME }));
    assert!(game.contains(&&GameEvent::MapLoad { map: DEFAULT_MAP }));
    assert!(game.contains(&&GameEvent::EntitySpawned {
        id: 1,
        appearance: Appearance {
            hero: "mannequin".into(),
            skin: None
        }
    }));
    let moves: Vec<(u32, [f32; 3])> = game
        .iter()
        .filter_map(|event| match event {
            GameEvent::EntityMoved { id: 1, tick, state } => Some((*tick, state.position)),
            _ => None,
        })
        .collect();
    assert!(moves.len() > 100, "{} déplacements", moves.len());
    assert!(
        moves.windows(2).all(|w| w[1].0 > w[0].0),
        "ticks croissants"
    );
    for (_, [x, y, z]) in &moves {
        let radius = (x * x + z * z).sqrt();
        assert!(
            (radius - BOT_RADIUS).abs() < 1e-3 && *y == 0.0,
            "hors du cercle : {x} {y} {z}"
        );
    }

    client.stop();
    let mut steps = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !steps.iter().any(|step| {
        matches!(
            step,
            Step::GameClosed {
                reason: "FIN du client",
                ..
            }
        )
    }) {
        assert!(Instant::now() < deadline, "étapes du bouchon : {steps:?}");
        if let Ok(step) = bouchon.steps.recv_timeout(Duration::from_millis(100)) {
            steps.push(step);
        }
    }
    let kinds: Vec<&str> = steps
        .iter()
        .map(|step| match step {
            Step::LobbyConnected { .. } => "lobby",
            Step::LoggedIn { .. } => "connexion",
            Step::PracticeRequested { .. } => "practice",
            Step::HandoffSent { .. } => "billet",
            Step::GameOpened { .. } => "partie",
            Step::MapLoaded { .. } => "map chargée",
            Step::GameClosed { .. } => "fin",
            Step::LobbyClosed { .. } => "lobby fermé",
        })
        // Le lobby et la partie se ferment sur deux fils du bouchon : l'ordre
        // dans lequel il les constate ne dit rien du client.
        .filter(|&kind| kind != "lobby fermé")
        .collect();
    assert_eq!(
        kinds,
        [
            "lobby",
            "connexion",
            "practice",
            "billet",
            "partie",
            "map chargée",
            "fin"
        ]
    );
    bouchon.stop();
}

#[test]
fn two_clients_play_side_by_side() {
    let mut bouchon = start();
    let spawn = |name: &str| {
        session::spawn(SessionConfig {
            lobby: bouchon.lobby.to_string(),
            name: name.into(),
            runtime: runtime(),
            hero: "mannequin".into(),
        })
    };
    let mut clients = [spawn("Un"), spawn("Deux")];
    for client in &mut clients {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < deadline, "pas d'entrée en jeu");
            match client.events.recv_timeout(Duration::from_millis(100)) {
                Ok(NetEvent::FirstMessage { id: 20302 }) => break,
                Ok(NetEvent::Ended { error }) => panic!("session terminée : {error:?}"),
                _ => {}
            }
        }
    }
    for client in &mut clients {
        client.stop();
    }
    bouchon.stop();
}

#[test]
fn faster_tick_rate_is_announced_and_followed() {
    let mut bouchon = Bouchon::start(Config {
        bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
        lobby_port: 0,
        game_port: 0,
        tick: Duration::from_millis(8),
        bots: 3,
        ..Config::default()
    })
    .expect("bouchon");
    let mut client = session::spawn(SessionConfig {
        lobby: bouchon.lobby.to_string(),
        name: "Rapide".into(),
        runtime: runtime(),
        hero: "mannequin".into(),
    });
    let mut announced = Vec::new();
    let mut spawned = std::collections::BTreeSet::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    let frames = loop {
        assert!(
            Instant::now() < deadline,
            "rythmes annoncés : {announced:?}"
        );
        match client.events.recv_timeout(Duration::from_millis(100)) {
            Ok(NetEvent::Game(GameEvent::SimulationRate { tick })) => announced.push(tick),
            Ok(NetEvent::Game(GameEvent::EntitySpawned { id, .. })) if id < 1000 => {
                spawned.insert(id);
            }
            Ok(NetEvent::Frames { count, .. }) => break count,
            Ok(NetEvent::Ended { error }) => panic!("session terminée : {error:?}"),
            _ => {}
        }
    };
    // D'abord le pas de la 1.74, puis celui que le monde synthétique annonce.
    assert_eq!(announced, [FRAME, Duration::from_millis(8)]);
    assert_eq!(spawned.into_iter().collect::<Vec<_>>(), [1, 2, 3]);
    // 125 Hz pendant au moins 5 s ; large marge pour les minuteries de Windows.
    assert!(frames > 350, "{frames} frames en 5 s à 125 Hz");
    client.stop();
    bouchon.stop();
}

/// Le bouchon simule le joueur à partir de ses commandes, avec la même
/// simulation que le client : la prédiction locale tombe juste.
#[test]
fn bouchon_moves_the_player_like_the_client_predicts() {
    use client_net::game::{Command, PlayerState};

    let mut bouchon = start();
    let mut client = session::spawn(SessionConfig {
        lobby: bouchon.lobby.to_string(),
        name: "Pilote".into(),
        runtime: runtime(),
        hero: "soldier-76".into(),
    });
    let heroes = std::cell::RefCell::new(Vec::new());
    let next_local = |client: &session::SessionHandle, wanted: &dyn Fn(u32) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < deadline, "pas d'état du joueur local");
            match client.events.recv_timeout(Duration::from_millis(100)) {
                Ok(NetEvent::Game(GameEvent::EntitySpawned { id, appearance })) => {
                    heroes.borrow_mut().push((id, appearance.hero));
                }
                Ok(NetEvent::Game(GameEvent::LocalPlayer {
                    id,
                    acknowledged,
                    state,
                    ..
                })) if wanted(acknowledged) => break (id, state),
                Ok(NetEvent::Ended { error }) => panic!("session terminée : {error:?}"),
                _ => {}
            }
        }
    };
    let (id, spawn): (u32, PlayerState) = next_local(&client, &|_| true);
    assert!(id >= 1000, "identifiant de joueur {id}");

    // Une seconde vers l'avant en diagonale, avec un saut au milieu.
    let commands: Vec<Command> = (1..=62)
        .map(|sequence| Command {
            sequence,
            forward: 127,
            right: 64,
            buttons: u16::from(sequence == 30),
            yaw: 0.7,
            pitch: 0.0,
            seen: 0,
        })
        .collect();
    for command in &commands {
        client.commands.send(*command).unwrap();
    }
    let (_, server) = next_local(&client, &|acknowledged| acknowledged == 62);
    let predicted = promethee_sim::replay(&spawn, &commands, FRAME.as_secs_f32());
    assert_eq!(server, predicted, "serveur et prédiction divergent");
    assert!(spawn.distance(&server) > 4.0, "le joueur n'a pas bougé");

    // Il est visible dans le monde, avec son héros.
    assert!(
        heroes.borrow().contains(&(id, "soldier-76".to_owned())),
        "apparitions : {:?}",
        heroes.borrow()
    );
    client.stop();
    bouchon.stop();
}

/// Sol à 1 m de 40 × 40 m, une marche de 0,3 m de z = −3 à z = 0, un mur à
/// z = 3 : boîtes fermées, faces vers l'extérieur.
fn relief() -> promethee_sim::collision::CollisionMesh {
    let mut vertices = Vec::new();
    let mut triangles = Vec::new();
    let mut boxed = |min: [f32; 3], max: [f32; 3]| {
        let base = vertices.len() as u32;
        for i in 0..8 {
            vertices.push([
                if i & 1 == 0 { min[0] } else { max[0] },
                if i & 2 == 0 { min[1] } else { max[1] },
                if i & 4 == 0 { min[2] } else { max[2] },
            ]);
        }
        // Six faces, sens trigonométrique vu de l'extérieur.
        for [a, b, c, d] in [
            [0, 4, 6, 2], // −X
            [1, 3, 7, 5], // +X
            [0, 1, 5, 4], // −Y
            [2, 6, 7, 3], // +Y
            [0, 2, 3, 1], // −Z
            [4, 5, 7, 6], // +Z
        ] {
            triangles.push([base + a, base + b, base + c]);
            triangles.push([base + a, base + c, base + d]);
        }
    };
    boxed([-20.0, 0.0, -20.0], [20.0, 1.0, 20.0]);
    boxed([-20.0, 1.0, -3.0], [20.0, 1.3, 0.0]);
    boxed([-20.0, 1.0, 3.0], [20.0, 4.0, 4.0]);
    promethee_sim::collision::CollisionMesh::new(vertices, triangles)
}

/// Le bouchon simule dans la géométrie de collision de la carte et
/// l'annonce : la prédiction du client, dans la même géométrie, tombe juste,
/// marche et mur compris.
#[test]
fn bouchon_simulates_in_the_map_collision_like_the_client() {
    use client_net::game::{Command, PlayerState};

    let mesh = std::sync::Arc::new(relief());
    let mut bouchon = Bouchon::start(Config {
        bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
        lobby_port: 0,
        game_port: 0,
        collision: Some(mesh.clone()),
        ..Config::default()
    })
    .expect("bouchon");
    let mut client = session::spawn(SessionConfig {
        lobby: bouchon.lobby.to_string(),
        name: "Relief".into(),
        runtime: runtime(),
        hero: "mannequin".into(),
    });
    let geometry = std::cell::Cell::new(None);
    let next_local = |client: &session::SessionHandle, wanted: &dyn Fn(u32) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < deadline, "pas d'état du joueur local");
            match client.events.recv_timeout(Duration::from_millis(100)) {
                Ok(NetEvent::Game(GameEvent::WorldGeometry { collision })) => {
                    geometry.set(Some(collision));
                }
                Ok(NetEvent::Game(GameEvent::LocalPlayer {
                    acknowledged,
                    state,
                    ..
                })) if wanted(acknowledged) => break state,
                Ok(NetEvent::Ended { error }) => panic!("session terminée : {error:?}"),
                _ => {}
            }
        }
    };
    let spawn: PlayerState = next_local(&client, &|_| true);
    assert_eq!(
        geometry.get(),
        Some(mesh.checksum()),
        "géométrie annoncée avant le joueur"
    );
    assert!(
        (spawn.position[1] - 1.0).abs() < 1e-5 && spawn.position[2] == -5.0,
        "apparition sur le sol de la carte : {spawn:?}"
    );

    // Deux secondes droit devant (+Z) : la marche, puis le mur.
    let commands: Vec<Command> = (1..=125)
        .map(|sequence| Command {
            sequence,
            forward: 127,
            ..Command::default()
        })
        .collect();
    // Par paquets, comme le client (au plus 16 par bloc).
    for chunk in commands.chunks(10) {
        for command in chunk {
            client.commands.send(*command).unwrap();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let server = next_local(&client, &|acknowledged| acknowledged == 125);
    let predicted = promethee_sim::replay_in(&spawn, &commands, FRAME.as_secs_f32(), Some(&mesh));
    assert_eq!(server, predicted, "serveur et prédiction divergent");
    assert!(
        server.position[2] > 2.0 && server.position[2] <= 3.0 - promethee_sim::RADIUS + 1e-3,
        "arrêté par le mur : {server:?}"
    );
    assert!(
        server.grounded && (server.position[1] - 1.0).abs() < 1e-4,
        "{server:?}"
    );
    client.stop();
    bouchon.stop();
}
