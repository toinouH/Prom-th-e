# Outils de contenu

Outils qui produisent les paquets d'assets de Prométhée (format neutre : glTF 2.0 + KTX2 + schémas maison). Le client ne lit que ces paquets.

| Dossier | Rôle | Licence | État |
| --- | --- | --- | --- |
| [`promethee-pack/`](promethee-pack/) | Empaquette un modèle glTF en paquet validé (manifeste SHA-256) dans `resources/` ; KTX2 et schémas maison à venir | MIT | v0 |
| `promethee-import/` | Lit les exports DataTool (`owmdl`, `owmat`, `owentity`, `owanimclip`, `owmap`) et les passe à `promethee-pack` | MIT | à venir |
| [`blender/`](blender/) | Scripts Blender (mannequin de test) ; add-on « Exporter vers Prométhée » à venir | GPL-3.0-or-later | scripts |

Deux chemins mènent au même paquet, donc à une seule validation :

- **Contenu d'Overwatch** (installation du joueur) : CASC → DataTool → `promethee-import` → `promethee-pack`.
- **Contenu créé** (modèles, maps communautaires) : Blender → glTF + propriétés personnalisées (`extras`) → `promethee-pack`.

## promethee-pack

```sh
cargo run -p promethee-pack -- --kind hero --name mannequin --out resources assets/test/mannequin/mannequin.glb
```

Le modèle doit être un `.glb` autonome (aucun fichier ni URL externe) contenant au moins un maillage. Le paquet est écrit dans `resources/heroes/mannequin/` (`model.glb` + `manifest.json`).

## Licences

Tout est sous [MIT](../LICENSE), sauf `blender/`, sous [GPL-3.0-or-later](blender/LICENSE) : un add-on utilise l'API Python de Blender, distribuée sous GPL. Chaque fichier source porte son identifiant SPDX.

Le code partagé va toujours du côté MIT : du code MIT peut être utilisé par l'add-on GPL, l'inverse non. Le client et les outils Rust ne dépendent jamais de `blender/`.

`promethee-import` ne contient ni code CASC, ni déchiffrement, ni clés : il ne traite que les fichiers que le joueur a lui-même exportés. Ses lecteurs sont écrits depuis une spécification des formats, sans reprendre le code de l'add-on io_scene_owm (GPL).
