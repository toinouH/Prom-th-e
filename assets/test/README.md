# Assets de test

Contenus originaux créés pour les tests du projet. Ils sont placés dans le **domaine public (CC0 1.0)** : chacun peut les réutiliser sans condition. Aucun ne provient d'Overwatch ni d'un autre jeu.

| Fichier | Contenu | Source |
| --- | --- | --- |
| `mannequin/mannequin.glb` | Mannequin abstrait : 1 maillage (3 661 sommets), squelette de 15 os, 2 matériaux, texture de repérage UV 64×64, animation de marche `walk` (1 s, boucle) | Généré par [`tooling/blender/scripts/build_mannequin.py`](../../tooling/blender/scripts/build_mannequin.py) |

Pour régénérer le mannequin (Blender 5, ou le module Python `bpy`) :

```sh
python3 tooling/blender/scripts/build_mannequin.py assets/test/mannequin/mannequin.glb
# ou
blender --background --python tooling/blender/scripts/build_mannequin.py -- assets/test/mannequin/mannequin.glb
```

Le script est sous GPL-3.0-or-later (il utilise l'API de Blender) ; le modèle qu'il produit est sous CC0.
