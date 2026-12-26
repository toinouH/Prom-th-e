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
| `machine.toml` | essai d'une machine modeste : le niveau `low`, puis un réglage changé à la fois |
| `pixels.toml` | images par seconde selon la résolution, le lissage et chaque effet |
| `relief.toml` | mêmes vues et même trajet, avec et sans relief des surfaces |
| `reflets.toml` | mêmes vues et même trajet à chaque niveau de reflets, et avec Blinn-Phong |
| `lampes.toml` | coût des lampes de la carte en 1080p, réglages au maximum |
| `sondes.toml` | mêmes vues et même trajet, ambiance uniforme puis selon le ciel visible |
| `ombres.toml` | images par seconde selon la qualité des ombres |
| `marche.toml` | 36 vues le long d'un trajet, pour comparer deux versions ou deux backends |
| `vues.toml`, `reglages.toml` | lieux connus, de près et de loin, à chaque niveau de réglage |
| `soleil.toml` | la même vue sous 16 directions du soleil |
| `trace.toml` | trajet court, pour une trace |

Les résultats des trajets sont dans le journal, aux lignes `trajet`, et dans `rapport.txt`, dans le dossier `out` du plan, avec le nom de la carte graphique et du pilote.

## Comparer deux versions

Un plan écrit toujours au même endroit : renommer `captures/marche` entre les deux, puis `python3 comparer.py captures/avant captures/marche planche.png`. Ouvrir la planche : des images vides sont identiques aussi.

## Savoir où passe le temps

```sh
cargo build --release -p client --features bevy/trace_chrome --target-dir target/trace
TRACE_CHROME=trace.json target/trace/release/promethee --captures tooling/mesures/trace.toml
python3 tooling/mesures/lire_trace.py trace.json
```

Copier l'exécutable à côté de `resources/`. La première compilation est longue (environ 5 min).

## Essayer une autre machine

Copier le dossier du jeu, avec `resources/` (la carte et le héros), et `machine.toml` à côté de l'exécutable, puis lancer, secteur branché :

```sh
promethee --captures machine.toml --backend gl
```

Les snapshots contiennent déjà `machine.toml`, et `mesurer-machine.bat` pour Windows : un double-clic suffit une fois la carte importée. L'essai dure quelques minutes et écrit `captures/machine/rapport.txt`. Il ne contient aucune image du jeu.

## Simuler une machine faible

- `--backend gl` : le chemin que prendra un Intel HD 4400. Sous Windows, OpenGL coûte surtout du temps de processeur.
- Limiter à deux cœurs, dans PowerShell : `(Get-Process promethee).ProcessorAffinity = 15`.
- `WGPU_FORCE_FALLBACK_ADAPTER=1` (Windows, DX12) : rendu logiciel WARP. Environ 1 image par seconde en 1600 × 900 ; ne sert qu'à comparer le coût des effets entre eux, avec une petite `size`.

Mesuré ainsi avec `pixels.toml` en 480 × 270 (durée médiane d'une image) :

| Réglage | ms |
|---|---|
| sans effet, résolution 50 % / 75 % / 100 % | 70 / 100 / 129 |
| + lissage ×4 | 208 |
| + lumières moyennes | 199 |
| + ombres basses | 209 |
| lissage, lumières et ombres moyennes | 376 |
| sans occlusion ambiante | 126 |

Lissage et résolution, sans autre effet :

| Résolution | sans lissage | avec lissage |
|---|---|---|
| 50 % | 70 | 106 |
| 67 % | 88 | 131 |
| 75 % | 98 | 148 |

Reflets, avec les autres réglages par défaut (`reflets.toml`, même taille) : coupés 392 ms, `simple` 456, `medium` 479. La variante Blinn-Phong n'est là que pour comparer.

Le niveau `low` en découle : 67 % avec lissage (à l'œil, 50 % est flou, et sans lissage les bords gênent même à 100 %), ni ombres ni lumières de la carte, mais l'occlusion ambiante, presque gratuite.

Lampes de la carte (`lampes.toml`, RTX 4060 Ti, DX12, 1080p), avant et après leur tri par portée, sens et cône, en images par seconde (deux passages alternés) :

| Réglage | avant | après |
|---|---|---|
| lumières moyennes | 417 | 438 |
| élevées, reflets | 329 | 385 |
| ultra | 196 | 233 |
| ultra, reflets | 165 | 194 |

`ultra` double la portée des lampes pour adoucir leur fin : c'est le réglage le plus cher. Avec les ombres des lampes, qui retirent aussi celles que cache un mur : 246 au lieu de 235 en `ultra`, 214 au lieu de 199 avec reflets (un passage), rien de mesurable en `élevées`.

Essayé sans succès : dessiner les objets du plus proche au plus lointain (branche `poc/ordre-dessin`), +1 % en `ultra` mais −4 % sous OpenGL, où changer de texture coûte cher.

Aucun de ces essais ne prédit les images par seconde d'une vraie machine.
