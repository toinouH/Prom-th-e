# Outils de contenu

Outils qui produisent les paquets d'assets de Prométhée (format neutre : glTF 2.0 + KTX2 + schémas maison). Le client ne lit que ces paquets.

| Dossier | Rôle | Licence | État |
| --- | --- | --- | --- |
| `promethee-pack/` | Empaquette glTF, images et description en paquet validé (KTX2, manifeste SHA-256) | MIT | à venir |
| `promethee-import/` | Lit les exports DataTool (`owmdl`, `owmat`, `owentity`, `owanimclip`, `owmap`) et les passe à `promethee-pack` | MIT | à venir |
| [`blender/`](blender/) | Add-on Blender « Exporter vers Prométhée » | GPL-3.0-or-later | à venir |

Deux chemins mènent au même paquet, donc à une seule validation :

- **Contenu d'Overwatch** (installation du joueur) : CASC → DataTool → `promethee-import` → `promethee-pack`.
- **Contenu créé** (modèles, maps communautaires) : Blender → glTF + propriétés personnalisées (`extras`) → `promethee-pack`.

## Licences

Tout est sous [MIT](../LICENSE), sauf `blender/`, sous [GPL-3.0-or-later](blender/LICENSE) : un add-on utilise l'API Python de Blender, distribuée sous GPL. Chaque fichier source porte son identifiant SPDX.

Le code partagé va toujours du côté MIT : du code MIT peut être utilisé par l'add-on GPL, l'inverse non. Le client et les outils Rust ne dépendent jamais de `blender/`.

`promethee-import` ne contient ni code CASC, ni déchiffrement, ni clés : il ne traite que les fichiers que le joueur a lui-même exportés. Ses lecteurs sont écrits depuis une spécification des formats, sans reprendre le code de l'add-on io_scene_owm (GPL).
