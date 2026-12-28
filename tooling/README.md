# Outils de contenu

Outils qui produisent les paquets d'assets de Prométhée (format neutre : glTF 2.0 + KTX2 + schémas maison). Le client ne lit que ces paquets.

| Dossier | Rôle | Licence | État |
| --- | --- | --- | --- |
| [`promethee-pack/`](promethee-pack/) | Empaquette un modèle glTF en paquet validé (manifeste SHA-256) dans `resources/` ; KTX2 et schémas maison à venir | MIT | v0 |
| [`promethee-import/`](promethee-import/) | Convertit les exports DataTool en glTF et les passe à `promethee-pack` ; [formats](promethee-import/FORMATS.md) | MIT | v0 : `.owmdl` |
| [`orpheus-bouchon/`](orpheus-bouchon/) | Serveur ORPHEUS bouchon (cleanroom, schémas synthétiques) pour tester la connexion du client sans le jeu | MIT | v0 |
| [`stu-dump/`](stu-dump/) | Écrit en JSON la logique d'un héros (graphes, capacités) avec la bibliothèque du DataTool du joueur ; lecture seule | MIT | v0 |
| [`mesures/`](mesures/) | Plans de captures et de trajets, scripts pour comparer deux versions et lire une trace | MIT | v0 |
| [`blender/`](blender/) | Scripts Blender (mannequin de test) ; add-on « Exporter vers Prométhée » à venir | GPL-3.0-or-later | scripts |

Deux chemins mènent au même paquet, donc à une seule validation :

- **Contenu d'Overwatch** (installation du joueur) : CASC → DataTool → `promethee-import` → `promethee-pack`.
- **Contenu créé** (modèles, maps communautaires) : Blender → glTF + propriétés personnalisées (`extras`) → `promethee-pack`.

## promethee-pack

```sh
cargo run -p promethee-pack -- --kind hero --name mannequin --out resources assets/test/mannequin/mannequin.glb
```

Le modèle doit être un `.glb` autonome (aucun fichier ni URL externe) contenant au moins un maillage. Le paquet est écrit dans `resources/heroes/mannequin/` (`model.glb` + `manifest.json`).

## promethee-import

```sh
# Modèle DataTool -> paquet dans resources/heroes/<nom>/
cargo run -p promethee-import -- --kind hero --name <nom> --out resources <modèle.owmdl>
# Ou seulement le glTF, pour l'ouvrir dans un visualiseur
cargo run -p promethee-import -- --glb modele.glb <modèle.owmdl>
```

Version 0 : modèles `.owmdl` 2.0 (maillages, normales, tangentes, UV, squelette, 4 influences par sommet). Les matériaux sont provisoires (un par identifiant) en attendant `.owmat` ; cartes `.owmap` 2.x (placements de modèles, convertis en glTF instancié, avec leurs model looks `.owmat` et les textures de couleur DDS embarquées ; lumières, sons et entités ignorés). Animations (`.owanimclip`) et entités (`.owentity`) viendront ensuite. Le lecteur est strict : version, tailles et indices sont vérifiés, et un fichier incohérent est refusé avec l'offset fautif. Spécification des formats : [`promethee-import/FORMATS.md`](promethee-import/FORMATS.md), établie d'après le code d'écriture de DataTool ([OWLib](https://github.com/overtools/OWLib), MIT).

## Licences

Tout est sous [MIT](../LICENSE), sauf `blender/`, sous [GPL-3.0-or-later](blender/LICENSE) : un add-on utilise l'API Python de Blender, distribuée sous GPL. Chaque fichier source porte son identifiant SPDX.

Le code partagé va toujours du côté MIT : du code MIT peut être utilisé par l'add-on GPL, l'inverse non. Le client et les outils Rust ne dépendent jamais de `blender/`.

`promethee-import` ne contient ni code CASC, ni déchiffrement, ni clés : il ne traite que les fichiers que le joueur a lui-même exportés. Ses lecteurs sont écrits depuis une spécification des formats, sans reprendre le code de l'add-on io_scene_owm (GPL).
