# Prométhée

[![CI](https://github.com/toinouH/Prom-th-e/actions/workflows/ci.yml/badge.svg)](https://github.com/toinouH/Prom-th-e/actions/workflows/ci.yml)

Client cleanroom en Rust pour **Overwatch 1 (build 1.74.0.0.104319)**, construit sur [Bevy](https://bevyengine.org) avec un rendu entièrement écrit en [Slang](https://shader-slang.org). Il se connecte au serveur [ORPHEUS](https://github.com/leafall903/ORPHEUS), qui sert de référence pour le protocole et le comportement.

> **État : premiers pas.** La chaîne de shaders, la première passe de rendu Slang (un triangle de démonstration), les tests de rendu par backend et le dossier de contenu `resources/` (paquets validés au démarrage) sont en place ; le client n'affiche pas encore les modèles et ne se connecte pas encore au serveur.

## Principes

- **Aucun asset.** Le dépôt ne contient aucun fichier, clé ou code de déchiffrement d'Overwatch. Le client lit un format neutre (glTF 2.0 + KTX2) produit par un convertisseur séparé, à partir de l'installation de chaque joueur.
- **Rendu 100 % Slang.** Bevy fournit l'ECS, les assets, la fenêtre et le debug ; les shaders du jeu sont en Slang, compilés et validés pour chaque backend au build.
- **Du matériel récent à l'Intel HD 4400.** Trois niveaux de qualité sur un seul chemin de rendu (forward clusterisé) ; le niveau bas tourne sans compute, sur OpenGL.
- **Serveur qui fait autorité.** Le client est open source : la protection contre la triche est côté serveur.

## Backends graphiques

| Plateforme | Par défaut | Secours |
| --- | --- | --- |
| Windows | DX12 | OpenGL |
| Linux | Vulkan | OpenGL |
| macOS | Metal | — |
| Navigateur | WebGPU | — |

Pour forcer un backend : `promethee --backend dx12|vulkan|metal|gl|webgpu` (ou la variable `WGPU_BACKEND`). Sous Windows, le snapshot contient aussi [`lancer-promethee.bat`](scripts/windows/lancer-promethee.bat), qui propose le choix dans un menu.

## Configuration

Le client lit `promethee.toml` à côté de l'exécutable (ou au chemin donné par la variable `PROMETHEE_CONFIG`). S'il est absent, il le recrée avec les valeurs par défaut ; s'il est invalide, le journal le signale et les valeurs par défaut s'appliquent.

```toml
[graphics]
max_fps = 60      # images par seconde maximum ; 0 = pas de limite
vsync = true      # synchronisation verticale
backend = "auto"  # auto, dx12, vulkan, metal ou gl

[assets]
dir = "resources" # contenu installé, relatif à l'exécutable

[preview]
hero = "mannequin" # héros affiché au démarrage ; "" = triangle de démonstration

[debug]
log_fps = false   # images/s réelles dans le journal (ou l'option --fps)
```

Pour le backend, `--backend` et `WGPU_BACKEND` passent avant le fichier ; pour le héros, `--hero <nom>` (ou `--no-hero`) passe avant `[preview]`. `promethee --help` liste les options. Le fichier commenté est dans [`crates/client/promethee.toml`](crates/client/promethee.toml) et inclus dans les snapshots de bureau. Dans le navigateur, c'est le navigateur qui cadence les images.

## Captures automatiques

`promethee --captures vues.toml` place la caméra à des endroits choisis, enregistre une image PNG (1600 × 900) de chacun, puis quitte : de quoi comparer deux versions sans jouer. Le plan est un fichier TOML :

```toml
out = "captures"          # dossier des images, relatif au plan
map = "practice-range"    # carte à charger ; absente : --map ou promethee.toml
size = [1600, 900]        # facultatif : fenêtre et images, en pixels

[[view]]
name = "pilier"           # pilier.png
eye = [12.0, 3.0, -4.0]   # à recopier de la ligne « vue (F1) » du journal
target = [10.0, 2.0, 0.0]
lighting = "high"         # facultatif, comme dans [graphics]
shadows = "off"           # facultatif
ambient_occlusion = true  # facultatif
relief = true             # facultatif
reflections = "medium"    # facultatif
sun = [30.0, 50.0]        # facultatif : azimut et hauteur, en degrés
render_scale = 0.75       # facultatif
antialiasing = false      # facultatif
```

Un plan peut aussi contenir des trajets : le héros les parcourt, aller et retour, et le journal donne les images par seconde (moyenne, 1 % d'images les plus lentes, image la plus longue). La limite d'images et la synchronisation verticale sont alors coupées. Des plans prêts à l'emploi sont dans [`tooling/mesures`](tooling/mesures/).

```toml
[[path]]
name = "course"
points = [[62.0, -2.0, -6.0], [74.0, -2.0, -17.0]]   # pieds du héros
speed = 5.5               # mètres par seconde
sweep = 60.0              # la tête tourne de ± 60° autour de la marche
laps = 2                  # allers-retours
shadows = "medium"        # facultatif, comme pour une vue
```

Les images montrent la carte du joueur : elles restent chez lui et ne vont pas dans le dépôt.

Dans RustRover, les configurations partagées `Promethee (carte)` et `Tests` sont dans `.run/`. La première lit la carte dans `target/release/resources/` (l'importer avec `--out target/release/resources`).

## Contenu : le dossier `resources/`

Les héros et les maps se rangent à côté de l'exécutable, dans `resources/heroes/<nom>/` et `resources/maps/<nom>/`. Chaque paquet a un `manifest.json` (tailles, empreintes SHA-256) ; au démarrage, le client vérifie tout et ignore les paquets invalides en le signalant dans le journal. Les paquets se créent avec [`promethee-pack`](tooling/) ; les snapshots de bureau contiennent déjà le mannequin de test (`heroes/mannequin`, CC0, voir [`assets/test/`](assets/test/)).

Au démarrage, le client place le héros choisi (`[preview] hero`, ou `promethee --hero soldier-76`) sur un sol en damier, animé (voir plus bas), avec le shader Slang [`model.slang`](crates/client-shaders/shaders/model.slang), et on le pilote : clic pour capturer la souris (Échap la libère et ouvre le menu des réglages graphiques), ZQSD en AZERTY ou WASD en QWERTY (touches physiques), espace pour sauter, souris pour regarder, clic gauche pour tirer, R pour recharger, V ou molette pour passer de la première à la troisième personne. `--orbit` revient à la simple visionneuse (rotation automatique, clic gauche maintenu pour tourner autour). Une partie sans texture prend la couleur de base de son matériau. Un héros absent ou illisible est signalé dans le journal, et un robot de secours, fait de pavés, prend sa place.

## Jouer en réseau : le serveur de Prométhée

[`tooling/promethee-server`](tooling/promethee-server/) est le serveur de Prométhée : une partie qui fait autorité, avec la même simulation que la prédiction du client ([`promethee-sim`](crates/sim/)) et le protocole natif v4 ([`promethee-proto`](crates/proto/), UDP, port 7777). Il n'est livré avec aucune donnée d'Overwatch : la carte (`collision.bin`) et les capacités des héros (`abilities.json`) viennent de l'export de celui qui héberge, et les joueurs doivent avoir les mêmes.

```sh
promethee-server --map practice-range            # collision lue dans resources/maps/practice-range/
promethee --connect 127.0.0.1 --map practice-range --hero soldier-76
```

`--protocol promethee` est le défaut (`[server] protocol` dans `promethee.toml`). Sous Windows, `essai-serveur.bat [backend] [héros] [carte] [joueurs]` lance le serveur et un ou plusieurs clients. En v2 : entrée en partie (`Hello` / `Welcome`), commandes renvoyées jusqu'à leur acquittement, état complet à chaque pas (`Snapshot`), tirs, ping ; ni chiffrement ni authentification encore. Le plan est dans le document de conception (section « Serveur natif Prométhée »).

### Mouvements des personnages

Un héros importé avec ses animations les joue sur son squelette complet : arrêt, course dans huit directions, sprint, en l'air, mêlés selon la vitesse ([`anim.rs`](crates/client/src/anim.rs), [`skeleton.rs`](crates/client-assets/src/skeleton.rs)). Elles viennent de l'installation du joueur, comme les modèles : extraire le héros avec DataTool **sans** `--skip-animations`, puis l'importer ; l'importeur reconnaît à leur mouvement la course, le sprint, le rechargement, le tir… ([`recognize.rs`](tooling/promethee-import/src/recognize.rs)), et [`animations.toml`](tooling/promethee-import/data/animations.toml) donne les exceptions. Soldat 76 et Tracer (deux pistolets, sans ses capacités pour l'instant) sont vérifiés.

Sans animations, les mouvements sont calculés, sur un squelette réduit à 15 segments reconnus par leur géométrie ([`rig.rs`](crates/client-assets/src/rig.rs)) : cela marche avec n'importe quel humanoïde, et un pied posé ne glisse pas. Un modèle non reconnu garde sa pose de référence.

La carte graphique déforme le maillage ([`pose.slang`](crates/client-shaders/shaders/modules/pose.slang)) : jusqu'à 1 024 os par personnage, et autant de personnages que nécessaire. Pas de mouvement avec `--captures` ni `--orbit`.

### Tir et robots d'entraînement

Le client et le serveur partagent le même code de tir ([`combat.rs`](crates/sim/src/combat.rs)) : une arme générique, le fusil d'entraînement, dont les valeurs sont les nôtres. Le joueur voit partir sa balle tout de suite ; le serveur la rejoue contre les cibles telles que le joueur les voyait à ce moment (16 pas en arrière au plus) et lui seul décide des touches. Les cibles sont des robots ([`arena.rs`](crates/sim/src/arena.rs)) qui tombent puis réapparaissent : `--bots` côté serveur (6 par défaut) et `[preview] bots` pour jouer hors ligne. Une carte peut dire où sont les siens (`range.json`, voir plus bas) : un sur trois tire alors sur le joueur qu'il voit. Le joueur a des points de vie, comptés par celui qui juge ; à zéro, il tombe et se relève trois secondes plus tard à son point de départ. Les capacités de chaque héros sont des valeurs dans [`heroes.rs`](crates/sim/src/heroes.rs), elles aussi les nôtres, que remplacent celles du jeu du joueur s'il les a extraites (voir plus bas). **Soldat 76** (`--hero soldier-76`), en version de base : son fusil, la course (Maj, vers l'avant, sans tirer), les roquettes (clic droit), qui explosent au premier obstacle et blessent autour, sauf ceux qu'un mur abrite, un champ de soins (E) et une visière (A), la capacité ultime, qui guide ses balles. **Tracer** (`--hero tracer`) : ses deux pistolets, un bond (Maj, trois charges), un retour en arrière (E) et une bombe collante (A), la capacité ultime, qui se charge avec le temps et les dégâts infligés. Les autres héros ont le fusil d'entraînement. Face à un serveur ORPHEUS, le joueur n'a pas d'arme. Les captures (`--captures`) se font sans robots ni interface, à la troisième personne, pour rester comparables.

### Capacités extraites du jeu

Une capacité est une brique écrite en Rust ([`abilities.rs`](crates/sim/src/abilities.rs)) et des réglages. Les réglages viennent du jeu du joueur :

1. [`tooling/stu-dump`](tooling/stu-dump/) écrit en JSON les fiches et les graphes du héros ;
2. `promethee-import --kind hero … --logic <dossier de stu-dump>` reconnaît chaque capacité (son graphe dit ce qu'elle fait et quelles animations il joue, sa fiche donne les valeurs avec leur unité, voir [`data/abilities.toml`](tooling/promethee-import/data/abilities.toml)) et écrit `abilities.json` dans le paquet ; `promethee-import --abilities <dossier>` montre seulement ce qui est reconnu. Les effets visuels que déclenche ce graphe (rubans, particules) deviennent `fx.json` et ses images ; ce qui n'est pas traduit est signalé. Vitesses, saut, gravité, taille du corps et appui au sol viennent de sa fiche de déplacement. Les tables d'animations complètent aussi les sauts : impulsion, envol, chute et réception par direction ;
3. le client et `promethee-server` lisent ce fichier ([`promethee-kits`](crates/kits/)).

Les points de vie, le chargeur, le rechargement et l'atténuation de l'arme viennent des mêmes fiches. La référence est la **file 2-2-2 à six contre six** : quand elle diffère de la fiche, la valeur vient des notes de version publiques, une par une dans [`data/6v6.toml`](tooling/promethee-import/data/6v6.toml), parce que le jeu installé ne la donne pas en clair.

Pour les robots d'un champ de tir et le point de départ : `stu-dump … carte:<nom>` lit les entités de la carte, et `promethee-import --range <resources/maps/nom> <cet export> [export d'un robot]` écrit `range.json` à côté de la carte installée. À refaire si la carte est réimportée.

Leur modèle est celui du paquet `heroes/training-bot` ; sans lui, ce sont des mannequins. Il s'extrait avec `DataTool … extract-npcs <export> "Training Bot" --skip-sound --convert-textures-type=dds` (modèle `00000000312E.00C`), puis `promethee-import --kind hero --name training-bot --out resources --logic <export de stu-dump du robot> <modèle.owmdl>` : la table d'animations du robot donne sa posture et son balancement.

Ce que l'importeur ne reconnaît pas est signalé et n'est pas deviné. Sans ce fichier, le jeu garde ses propres valeurs. L'état d'un joueur (position, arme, charges, chemin récent) est une simple valeur copiable et le temps se compte en pas : rejouer les mêmes commandes redonne exactement la même partie, ce dont se servent la prédiction et, plus tard, un mode replay.

## Rejoindre un serveur ORPHEUS

Le client sait rejoindre la Practice Range d'un serveur [ORPHEUS](https://github.com/leafall903/ORPHEUS) (branche `rust`). Il se connecte directement au lobby (TCP 3724) : pas de Battle.net, ni de clé côté client. Il lit les schémas des messages dans le **runtime ORPHEUS** tiré de ton jeu : ORPHEUS le crée au premier lancement avec `--game` (`orpheus serve --game "D:\Overwatch"`) et le garde dans `%LOCALAPPDATA%\ORPHEUS\runtime-104319` (`$XDG_DATA_HOME/ORPHEUS/runtime-104319` sous Linux), où Prométhée le trouve tout seul ; `--runtime` ou `ORPHEUS_RUNTIME_DIR` pour un autre dossier. Ces fichiers ne sont jamais dans ce dépôt.

```sh
promethee --connect 127.0.0.1 --protocol orpheus --name Joueur
```

ou, dans `promethee.toml` :

```toml
[server]
address = "127.0.0.1"                 # lobby ORPHEUS ; port 3724 par défaut
name = "Joueur"                       # vide : compte local par défaut (même machine)
runtime = 'C:\chemin\runtime-104319'  # vide : ORPHEUS_RUNTIME_DIR, puis le cache d'ORPHEUS
```

Étapes, visibles dans le journal et le titre de la fenêtre : lobby joint, connexion, Practice Range demandée, passation de partie, lien UDP ouvert, map à charger. Le client confirme aussitôt « map chargée » (ce qui déclenche l'entrée en jeu côté serveur), envoie un ping par seconde et renvoie ses messages fiables tant qu'ils ne sont pas acquittés. Le journal note le premier message reçu de chaque type, puis toutes les 5 s un bilan : messages reçus, octets de monde non décodés, ping. Le contenu du monde (entités, StateScript) est reçu mais **pas encore décodé** : le client n'affiche pas encore la map envoyée par le serveur (voir `--map` pour une carte installée). Pas encore dans le navigateur, qui ne peut ouvrir ni TCP ni UDP (il faudra une passerelle WebSocket/WebTransport).

### Sans le jeu : le serveur bouchon

[`tooling/orpheus-bouchon`](tooling/orpheus-bouchon/) est un serveur cleanroom qui parle juste assez du protocole 1.74 pour tout le parcours de connexion (lobby, Practice Range, lien UDP à 62,5 Hz, ping, entrée en jeu), avec des **schémas synthétiques** écrits pour le projet. Il simule le joueur avec la même fonction que la prédiction du client, sur un sol plat ou dans la géométrie de collision d'une carte (`--collision resources/maps/<carte>/collision.bin`, dont il annonce l'empreinte : le client ne prédit dans la carte que si c'est la même). Son « monde » est au format synthétique `PBW3` : des bots qui tournent en cercle (`--bots`, `--bot-hero`), au pas de simulation choisi (`--tick-hz`, 62,5 Hz par défaut). Il sert aux tests (`cargo test -p orpheus-bouchon` y connecte le vrai client) et aux essais sans Overwatch :

```sh
orpheus-bouchon --bind 127.0.0.1
promethee --connect 127.0.0.1 --protocol orpheus --runtime runtime-bouchon
```

Les snapshots de bureau contiennent `tools/orpheus-bouchon` et `runtime-bouchon/` ; sous Windows, `essai-bouchon.bat [backend] [héros] [carte]` lance les deux (avec la collision de la carte si son paquet en a une) et écrit le journal du client dans `journal-bouchon.txt`. Ses schémas ne valent que face au bouchon : un vrai ORPHEUS demande le runtime généré depuis le jeu.

### Simulation et entités

Le jeu ne voit pas le protocole : chaque adaptateur (ORPHEUS aujourd'hui, protocole natif plus tard) produit des événements neutres (`client_net::game`) : pas de simulation annoncé par le serveur, map, entités avec leur apparence (héros, skin conservé mais seul le skin de base est affiché), déplacements datés au tick du serveur. Le client les applique dans une simulation à pas fixe (`FixedUpdate`, au pas annoncé ; rattrapage plafonné à 4 pas après un gel) et interpole chaque entité deux pas dans le passé pour l'affichage, quel que soit le nombre d'images par seconde. Les entités sont dessinées par instances, avec le modèle de leur héros pris dans `resources/heroes/`. Le mouvement du joueur est dans une crate partagée, [`promethee-sim`](crates/sim/), exécutée à l'identique par le serveur et par le client : le client prédit son héros à chaque pas, envoie ses commandes, et quand le serveur lui renvoie l'état obtenu pour la commande N, il compare, repart de l'état du serveur en cas d'écart et rejoue les commandes suivantes ; l'écart affiché est résorbé en douceur. Face au bouchon, les commandes partent dans un bloc synthétique (`PBC1`) et le bouchon simule chaque joueur ; les joueurs se voient entre eux. Avec `--map <nom>` (ou `[preview] map`), le client affiche une carte installée dans `resources/maps/<nom>/`, importée avec `promethee-import --kind map`, avec ses textures de couleur. Elle est recalée pour que le sol du point d'apparition soit à hauteur 0 : la surface la plus basse sous l'origine qui laisse au moins 2,2 m libres au-dessus, donc pas un toit. Les textures restent dans le format compressé du GPU (BC) et sont rangées par catégorie (format, taille) dans des tableaux de textures, un chemin commun à tous les backends. Un GPU sans formats BC les reçoit décompressées. Les spécialisations par backend sont listées dans l'[issue n° 3](https://github.com/toinouH/Prom-th-e/issues/3). Pas encore de collisions (sol plat). La dilatation du temps et les réglages de latence viendront ensuite ([issue n° 2](https://github.com/toinouH/Prom-th-e/issues/2)).

## Prérequis

- **Rust 1.100** ou plus récent.
- **slangc**, le compilateur Slang, version figée dans [`crates/client-shaders/SLANG_VERSION`](crates/client-shaders/SLANG_VERSION). Au choix :
  - le [SDK Vulkan](https://vulkan.lunarg.com/sdk/home), qui contient `slangc`, avec la variable `VULKAN_SDK` définie ;
  - une [release de Slang](https://github.com/shader-slang/slang/releases), avec `slangc` dans le `PATH` ;
  - la variable `SLANGC` pointant vers l'exécutable.
- Sous Linux, les en-têtes habituels de Bevy pour la fenêtre (X11 ou Wayland).

Une autre version de `slangc` que celle figée n'est qu'un avertissement au build.

## Compiler et lancer

```sh
cargo test --workspace          # tests + compilation/validation de tous les shaders
cargo run --bin promethee       # backend par défaut de la plateforme
cargo run --bin promethee -- --backend gl
```

### Client navigateur (WebGPU)

```sh
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown --bin promethee
wasm-bindgen --target web --no-typescript --out-dir web-dist --out-name promethee \
  target/wasm32-unknown-unknown/release/promethee.wasm
cp web/index.html web-dist/
python3 -m http.server -d web-dist 8080   # puis http://localhost:8080
```

La version de `wasm-bindgen-cli` doit être exactement celle de la crate `wasm-bindgen` dans `Cargo.lock`. La page doit être servie en HTTP (pas en `file://`), dans un navigateur avec WebGPU.

### Tests de rendu

`crates/client-render/tests/` dessine le triangle de démonstration hors écran et vérifie les pixels (couleurs, orientation, teinte de l'uniform) : une fois avec wgpu seul, en SPIR-V et en WGSL, et une fois avec la vraie passe Bevy. Le backend se choisit avec `WGPU_BACKEND` :

```sh
WGPU_BACKEND=gl cargo test -p client-render --tests
```

Sans GPU, ces tests sont ignorés, sauf si `PROMETHEE_GPU_TESTS=1` : ils échouent alors. Avec `PROMETHEE_RENDER_DUMP=<dossier>`, les images rendues y sont enregistrées en PPM.

## Intégration continue et snapshots

À chaque push sur `main` (et sur les pull requests), GitHub Actions vérifie le formatage et clippy, puis compile et teste le client sous Linux, Windows et macOS, et compile le client navigateur (wasm32 + WebGPU), avec `slangc` installé à la version de `SLANG_VERSION`.

Les pushes sur `main` publient en plus un **snapshot** par plateforme (binaire `promethee` avec `promethee.toml`, `resources/` et les outils `tools/promethee-pack` et `tools/promethee-import` ; ou paquet web), téléchargeable depuis la page du run dans l'onglet [Actions](https://github.com/toinouH/Prom-th-e/actions). Les snapshots **expirent au bout de 7 jours** (`SNAPSHOT_RETENTION_DAYS` dans `.github/workflows/ci.yml`) pour ne pas encombrer le stockage ; de plus, seuls les artefacts des **3 derniers runs réussis** de `main` (et des runs plus récents, même échoués) sont conservés (`SNAPSHOT_KEEP_SUCCESSFUL_RUNS`). On peut aussi en produire un à la demande avec « Run workflow ».

## Organisation

| Crate | Rôle |
| --- | --- |
| [`client`](crates/client) | Binaire `promethee` : application Bevy, choix du backend |
| [`client-render`](crates/client-render) | Socle du rendu : backends, niveaux de qualité, enregistrement des shaders |
| [`client-shaders`](crates/client-shaders) | Shaders Slang ; le `build.rs` les compile et les valide pour toutes les cibles |
| [`client-net`](crates/client-net) | Réseau en trois couches : transport, protocole ORPHEUS, jeu |
| [`client-assets`](crates/client-assets) | Format neutre des paquets : manifeste adressé par SHA-256, vérifications, scan de `resources/` |
| [`promethee-pack`](tooling/promethee-pack) | Outil : empaquette un modèle glTF en paquet pour `resources/` |
| [`promethee-import`](tooling/promethee-import) | Outil : convertit les exports DataTool (`.owmdl`) en paquets, via `promethee-pack` |

### Chaîne de shaders

Chaque `crates/client-shaders/shaders/*.slang` est compilé par `slangc` en SPIR-V (avec sa réflexion JSON), puis naga le valide et le traduit vers WGSL, HLSL, MSL, GLSL 3.30 et GLSL ES 3.00. **Si une seule cible échoue, le build échoue.** Le GLSL généré est aussi vérifié contre les identifiants réservés (`__`) que les pilotes OpenGL stricts refusent.

Le `build.rs` génère aussi, depuis la réflexion de Slang, des **liaisons Rust typées** par shader : groupe et liaison de chaque paramètre, et une struct par constant buffer avec `to_bytes()` aux offsets calculés par Slang (ex. `client_shaders::triangle::FrameParams`). Si un shader change, le code Rust qui l'utilise ne compile plus.

Le client embarque le SPIR-V (bureau) et le WGSL (navigateur). Les autres traductions restent dans le dossier de build pour inspection. Les modules importables (`import color;`) vont dans `shaders/modules/` et ne sont pas compilés seuls.

## Licence

| Partie | Licence |
| --- | --- |
| Client, crates, outils Rust, scripts | [MIT](LICENSE) |
| `tooling/blender/` (add-on Blender) | [GPL-3.0-or-later](tooling/blender/LICENSE), imposée par l'API de Blender |

Chaque fichier source porte son identifiant SPDX (`SPDX-License-Identifier`). Le client ne dépend jamais du code GPL.

Le protocole réseau s'appuie sur la crate `orpheus-wire` d'[ORPHEUS](https://github.com/leafall903/ORPHEUS) (MIT, © 2026 Arlecchino, © 2026 leafall903 et les contributeurs d'ORPHEUS), figée à un commit dans `Cargo.toml` ; la lecture du canal de messages de partie (`crates/client-net/src/orpheus/channel.rs`) en est portée, comme le sens de la fiche de déplacement et sa loi de vitesse (`crates/sim/src/mover.rs`). Voir [`tooling/`](tooling/) pour la chaîne d'assets.

Overwatch et ses assets appartiennent à leurs ayants droit ; ce projet n'est ni affilié à Blizzard Entertainment ni approuvé par elle.
