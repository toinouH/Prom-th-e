# Mesures et captures

Plans pour `promethee --captures` et petits scripts pour lire les résultats. Rien d'ici n'est compilé ; un test vérifie seulement que les plans se lisent.

Chaque plan charge la carte `practice-range`, à importer d'abord dans `resources/` (voir [`promethee-import`](../promethee-import/)). Les images vont dans `captures/`, ignoré par git : elles montrent la carte du joueur et restent chez lui.

```sh
cargo build --release -p client
target/release/promethee --captures tooling/mesures/cout.toml --backend gl
```

| Plan | Contenu |
|---|---|
| `cout.toml` | images par seconde, un effet à la fois |
| `pixels.toml` | images par seconde selon la résolution, le lissage et chaque effet |
| `ombres.toml` | images par seconde selon la qualité des ombres |
| `marche.toml` | 36 vues le long d'un trajet, pour comparer deux versions ou deux backends |
| `vues.toml`, `reglages.toml` | lieux connus, de près et de loin, à chaque niveau de réglage |
| `soleil.toml` | la même vue sous 16 directions du soleil |
| `trace.toml` | trajet court, pour une trace |

Les résultats des trajets sont dans le journal, aux lignes `trajet`.

## Comparer deux versions

Un plan écrit toujours au même endroit : renommer `captures/marche` entre les deux, puis `python3 comparer.py captures/avant captures/marche planche.png`. Ouvrir la planche : des images vides sont identiques aussi.

## Savoir où passe le temps

```sh
cargo build --release -p client --features bevy/trace_chrome --target-dir target/trace
TRACE_CHROME=trace.json target/trace/release/promethee --captures tooling/mesures/trace.toml
python3 tooling/mesures/lire_trace.py trace.json
```

Copier l'exécutable à côté de `resources/`. La première compilation est longue (environ 5 min).

## Simuler une machine faible

- `--backend gl` : le chemin que prendra un Intel HD 4400. Sous Windows, OpenGL coûte surtout du temps de processeur.
- Limiter à deux cœurs, dans PowerShell : `(Get-Process promethee).ProcessorAffinity = 15`.
- `WGPU_FORCE_FALLBACK_ADAPTER=1` (Windows, DX12) : rendu logiciel WARP. Environ 1 image par seconde en 1600 × 900 ; ne sert qu'à comparer le coût des effets entre eux, avec une petite `size`.

Aucun de ces essais ne prédit les images par seconde d'une vraie machine.
