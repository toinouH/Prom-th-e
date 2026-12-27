# Contenu installé

Ce dossier contient les héros et les maps que Prométhée charge au démarrage. Chaque paquet est un dossier avec un `manifest.json` (empreintes SHA-256) et ses fichiers :

```
resources/
  heroes/<nom>/manifest.json, model.glb, et si l'export les a : weapon.glb (arme), arms.glb (bras), rocket.glb (projectile), effects/*.dds
  maps/<nom>/manifest.json, ...
```

Les paquets se créent avec les outils du dossier `tools/`, lancés depuis le dossier du jeu :

```sh
# Un modèle glTF (.glb), par exemple créé dans Blender
tools/promethee-pack --kind hero --name <nom> --out resources <modèle.glb>

# Un modèle exporté par DataTool (.owmdl) depuis ta propre installation
tools/promethee-import --kind hero --name <nom> --out resources <modèle.owmdl>
```

Sous Windows : `tools\promethee-import.exe ...`. Avec `--glb <sortie.glb>` au lieu de `--kind/--name/--out`, `promethee-import` écrit seulement le glTF, pour l'ouvrir dans un visualiseur.

Pour afficher un héros : `promethee --hero <nom>`, ou `hero = "<nom>"` dans la section `[preview]` de `promethee.toml`.

Au démarrage, le client vérifie chaque paquet et ignore ceux qui sont invalides en le signalant dans le journal. L'emplacement de ce dossier se règle dans `promethee.toml` (`[assets] dir`).

Le paquet `heroes/mannequin` fourni avec les snapshots est le modèle de test du projet (domaine public, CC0). Le reste du contenu est de ta responsabilité : n'y place que des fichiers que tu as le droit d'utiliser.
