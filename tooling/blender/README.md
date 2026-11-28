# Add-on Blender « Exporter vers Prométhée »

> Ce dossier est sous **GPL-3.0-or-later** (voir [LICENSE](LICENSE)), contrairement au reste du dépôt (MIT).

## Scripts

- [`scripts/build_mannequin.py`](scripts/build_mannequin.py) : génère le mannequin de test (`assets/test/mannequin/mannequin.glb`, CC0). Voir [`assets/test/`](../../assets/test/).

## Add-on (à venir)

Objectif : créer du contenu pour Prométhée directement dans Blender, puis l'empaqueter en un clic.

- Panneaux pour poser points d'apparition, zones de gameplay et maillages de collision, stockés en propriétés personnalisées (exportées dans les `extras` glTF).
- Choix du shader Slang et des paramètres de chaque matériau.
- Export glTF puis appel de `promethee-pack`.

En attendant, une convention de nommage et les propriétés personnalisées de Blender suffisent : `promethee-pack` lit les `extras` du glTF.

Pourquoi la GPL : un add-on utilise l'API Python de Blender, distribuée sous GPL. Cet add-on ne fait que produire des fichiers ; ni le client ni les outils Rust (MIT) n'en dépendent.
