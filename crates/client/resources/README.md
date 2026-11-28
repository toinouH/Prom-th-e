# Contenu installé

Ce dossier contient les héros et les maps que Prométhée charge au démarrage. Chaque paquet est un dossier avec un `manifest.json` (empreintes SHA-256) et ses fichiers :

```
resources/
  heroes/<nom>/manifest.json, model.glb
  maps/<nom>/manifest.json, ...
```

Les paquets se créent avec `promethee-pack` :

```sh
promethee-pack --kind hero --name <nom> --out resources <modèle.glb>
```

Au démarrage, le client vérifie chaque paquet et ignore ceux qui sont invalides en le signalant dans le journal. L'emplacement de ce dossier se règle dans `promethee.toml` (`[assets] dir`).

Le paquet `heroes/mannequin` fourni avec les snapshots est le modèle de test du projet (domaine public, CC0). Le reste du contenu est de ta responsabilité : n'y place que des fichiers que tu as le droit d'utiliser.
