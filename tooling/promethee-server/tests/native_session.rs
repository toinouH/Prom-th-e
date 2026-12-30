// SPDX-License-Identifier: MIT
//! Le vrai client réseau (`client_net::native`) contre `promethee-server`,
//! en local : entrée en partie, commandes appliquées et acquittées, deux
//! joueurs qui se voient, départ.

use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, Instant};

use client_net::game::{Command, GameEvent, ShotKind};
use client_net::native::{self, NativeConfig};
use client_net::session::{NetEvent, SessionHandle};
use promethee_server::{Config, Event, Server};
use promethee_sim::combat::WeaponState;

fn server() -> Server {
    Server::start(Config {
        bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
        port: 0,
        map: "practice-range".into(),
        ..Config::default()
    })
    .expect("serveur")
}

fn client(server: &Server, name: &str, hero: &str) -> SessionHandle {
    native::spawn(NativeConfig {
        server: server.address.to_string(),
        name: name.into(),
        hero: hero.into(),
    })
}

/// Lit les événements jusqu'à ce que `wanted` en accepte un (10 s au plus).
fn wait_for<T>(handle: &SessionHandle, mut wanted: impl FnMut(&NetEvent) -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "événement attendu pas arrivé");
        if let Ok(event) = handle.events.recv_timeout(left) {
            if let NetEvent::Ended { error } = &event {
                panic!("session terminée : {error:?}");
            }
            if let Some(value) = wanted(&event) {
                return value;
            }
        }
    }
}

#[test]
fn native_client_plays_against_the_server() {
    let mut server = server();
    let mut first = client(&server, "Premier", "soldier-76");
    let map = wait_for(&first, |e| match e {
        NetEvent::MapAnnounced { name } => Some(name.clone()),
        _ => None,
    });
    assert_eq!(map, "practice-range");
    let (id, start) = wait_for(&first, |e| match e {
        NetEvent::Game(GameEvent::LocalPlayer { id, state, .. }) => Some((*id, *state)),
        _ => None,
    });
    assert!(matches!(
        server.events.recv_timeout(Duration::from_secs(5)),
        Ok(Event::Joined { name, .. }) if name == "Premier"
    ));

    // 30 pas en avant : acquittés, et le joueur a avancé.
    for sequence in 1..=30 {
        first
            .commands
            .send(Command {
                sequence,
                forward: 127,
                right: 0,
                buttons: 0,
                yaw: 0.0,
                pitch: 0.0,
                seen: 0,
            })
            .unwrap();
    }
    let moved = wait_for(&first, |e| match e {
        NetEvent::Game(GameEvent::LocalPlayer {
            acknowledged: 30,
            state,
            ..
        }) => Some(*state),
        _ => None,
    });
    let travelled = moved.position[2] - start.position[2];
    assert!(
        // Le départ n'est pas tout à fait instantané.
        (0.0..0.1).contains(&(30.0 * 0.016 * promethee_sim::MOVE_SPEED - travelled)),
        "parcouru {travelled} m"
    );

    // Un second joueur voit le premier, et inversement.
    let mut second = client(&server, "Second", "mannequin");
    let seen = wait_for(&second, |e| match e {
        NetEvent::Game(GameEvent::EntitySpawned {
            id: seen,
            appearance,
        }) if *seen == id => Some(appearance.hero.clone()),
        _ => None,
    });
    assert_eq!(seen, "soldier-76");
    wait_for(&first, |e| match e {
        NetEvent::Game(GameEvent::EntitySpawned { appearance, .. })
            if appearance.hero == "mannequin" =>
        {
            Some(())
        }
        _ => None,
    });

    // Le second part : le premier le voit disparaître.
    second.stop();
    wait_for(&first, |e| match e {
        NetEvent::Game(GameEvent::EntityDespawned { id: gone }) if *gone != id => Some(()),
        _ => None,
    });
    first.stop();
    server.stop().unwrap();
}

/// Un client abat un robot : tirs jugés par le serveur, points de vie
/// annoncés, munitions comptées, puis réapparition.
#[test]
fn a_client_shoots_a_bot_down() {
    let server = Server::start(Config {
        bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
        port: 0,
        bots: 1,
        ..Config::default()
    })
    .expect("serveur");
    let handle = client(&server, "Tireur", "mannequin");
    let start = wait_for(&handle, |e| match e {
        NetEvent::Game(GameEvent::LocalPlayer { state, gear, .. }) => {
            assert_eq!(gear.unwrap().0.ammo, 30);
            Some(*state)
        }
        _ => None,
    });
    let (bot, place) = wait_for(&handle, |e| match e {
        NetEvent::Game(GameEvent::EntityMoved { id, state, .. }) if *id < 1000 => {
            Some((*id, state.position))
        }
        _ => None,
    });
    let [dx, dz] = [0, 2].map(|k| place[k] - start.position[k]);
    let aim = Command {
        buttons: promethee_sim::combat::FIRE,
        yaw: dx.atan2(dz),
        pitch: (-0.7f32 / dx.hypot(dz)).atan(),
        ..Command::default()
    };
    // Dix balles de 20 points, à 0,12 s d'intervalle.
    for sequence in 1..=80 {
        handle.commands.send(Command { sequence, ..aim }).unwrap();
    }
    let (mut damage, mut numbers) = (0, Vec::new());
    wait_for(&handle, |e| match e {
        NetEvent::Game(GameEvent::Shot(shot)) => {
            numbers.push(shot.number);
            let hit = shot.hit.expect("le robot est droit devant");
            assert_eq!(hit.target, bot);
            damage += hit.damage;
            hit.killed.then_some(())
        }
        _ => None,
    });
    assert_eq!(damage, promethee_sim::arena::BOT_HEALTH);
    assert_eq!(numbers, (1..=10).collect::<Vec<u32>>());
    let health = |wanted: u16| {
        move |e: &NetEvent| match e {
            NetEvent::Game(GameEvent::EntityHealth { health, .. }) if *health == wanted => Some(()),
            _ => None,
        }
    };
    wait_for(&handle, health(promethee_sim::arena::BOT_HEALTH));
}

/// Soldat 76 court, puis ses roquettes blessent un robot.
#[test]
fn a_soldier_sprints_and_launches_rockets() {
    let server = Server::start(Config {
        bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
        port: 0,
        bots: 1,
        ..Config::default()
    })
    .expect("serveur");
    let handle = client(&server, "Soldat", "soldier-76");
    let start = wait_for(&handle, |e| match e {
        NetEvent::Game(GameEvent::LocalPlayer { state, .. }) => Some(*state),
        _ => None,
    });
    let place = wait_for(&handle, |e| match e {
        NetEvent::Game(GameEvent::EntityMoved { id, state, .. }) if *id < 1000 => {
            Some(state.position)
        }
        _ => None,
    });
    for sequence in 1..=20 {
        let run = Command {
            sequence,
            forward: 127,
            buttons: promethee_sim::SPRINT,
            ..Command::default()
        };
        handle.commands.send(run).unwrap();
    }
    let after = wait_for(&handle, |e| match e {
        NetEvent::Game(GameEvent::LocalPlayer {
            acknowledged: 20,
            state,
            ..
        }) => Some(*state),
        _ => None,
    });
    let run = after.position[2] - start.position[2];
    let expected = 20.0 * 0.016 * promethee_sim::MOVE_SPEED * 1.5;
    assert!((0.0..0.1).contains(&(expected - run)), "{run} m");
    let [dx, dz] = [0, 2].map(|k| place[k] - after.position[k]);
    handle
        .commands
        .send(Command {
            sequence: 21,
            buttons: promethee_sim::combat::ROCKETS,
            yaw: dx.atan2(dz),
            pitch: (-0.7f32 / dx.hypot(dz)).atan(),
            ..Command::default()
        })
        .unwrap();
    let mut kinds = Vec::new();
    let hit = wait_for(&handle, |e| match e {
        NetEvent::Game(GameEvent::Shot(shot)) => {
            kinds.push(shot.kind);
            shot.hit
        }
        _ => None,
    });
    assert_eq!(kinds, [ShotKind::Launch, ShotKind::Blast]);
    assert_eq!(hit.damage, 110);
}

/// Bond et retour en arrière donnent la même chose sur le serveur que dans la
/// simulation partagée, avec les valeurs d'un paquet de héros.
#[test]
fn a_tracer_dashes_and_rewinds_with_the_values_of_her_package() {
    use promethee_sim::abilities::{ABILITY_1, ABILITY_2, Abilities, step_hero};
    let heroes = std::env::temp_dir().join(format!("promethee-kits-{}", std::process::id()));
    let folder = heroes.join("tracer");
    std::fs::create_dir_all(&folder).unwrap();
    let json = r#"{ "format": 1, "abilities": [
        { "name": "Bond", "button": "ability1", "charges": 2, "cooldown": 1.0,
          "effect": { "type": "dash", "distance": 4.0 } },
        { "name": "Retour", "button": "ability2", "cooldown": 5.0,
          "effect": { "type": "rewind", "window": 0.5, "duration": 0.2 } } ] }"#;
    std::fs::write(folder.join(promethee_kits::FILE), json).unwrap();
    let (kit, problem) = promethee_kits::load(&folder, "tracer");
    assert!(problem.is_none());
    let server = Server::start(Config {
        bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
        port: 0,
        heroes: Some(heroes.clone()),
        ..Config::default()
    })
    .expect("serveur");
    let handle = client(&server, "Tracer", "tracer");
    let mut state = wait_for(&handle, |e| match e {
        NetEvent::Game(GameEvent::LocalPlayer { state, .. }) => Some(*state),
        _ => None,
    });
    std::fs::remove_dir_all(&heroes).unwrap();
    let mut weapon = WeaponState::full(&kit.weapon);
    let mut abilities = Abilities::full(&kit);
    let start = state;
    for sequence in 1..=60 {
        let command = Command {
            sequence,
            forward: 127,
            buttons: match sequence {
                10 => ABILITY_1,
                40 => ABILITY_2,
                _ => 0,
            },
            ..Command::default()
        };
        handle.commands.send(command).unwrap();
        // Au rythme du jeu : le serveur ne garde qu'une seconde de commandes.
        std::thread::sleep(std::time::Duration::from_millis(4));
        let gear = (&mut weapon, &mut abilities);
        (state, _) = step_hero(&state, gear, &kit, &command, 0.016, None);
        if sequence == 20 {
            assert!(state.position[2] - start.position[2] > 5.5);
        }
    }
    let (server_state, gear) = wait_for(&handle, |e| match e {
        NetEvent::Game(GameEvent::LocalPlayer {
            acknowledged: 60,
            state,
            gear,
            ..
        }) => Some((*state, gear.unwrap())),
        _ => None,
    });
    assert!(server_state.distance(&state) < 1e-3);
    assert!(gear.1.agrees(&abilities.state));
    assert_eq!(gear.1.slots[1].charges, 0);
}

#[test]
fn invalid_hero_is_refused() {
    let server = server();
    let handle = client(&server, "X", "Soldier: 76");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match handle.events.recv_timeout(deadline - Instant::now()) {
            Ok(NetEvent::Ended { error: Some(error) }) => {
                assert!(error.contains("refusé"), "{error}");
                break;
            }
            Ok(_) => {}
            Err(_) => panic!("refus attendu"),
        }
    }
}

#[test]
fn silent_server_ends_the_session() {
    // Personne n'écoute sur ce port : abandon après le délai de connexion.
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let address = socket.local_addr().unwrap();
    drop(socket);
    let handle = native::spawn(NativeConfig {
        server: address.to_string(),
        name: "X".into(),
        hero: "mannequin".into(),
    });
    match handle.events.recv_timeout(Duration::from_secs(15)) {
        Ok(NetEvent::Connecting { .. }) => {}
        other => panic!("{other:?}"),
    }
    match handle.events.recv_timeout(Duration::from_secs(15)) {
        Ok(NetEvent::Ended { error: Some(error) }) => assert!(error.contains("pas de réponse")),
        other => panic!("{other:?}"),
    }
}
