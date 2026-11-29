# Formats DataTool lus par promethee-import

Spécification rédigée pour Prométhée à partir du code d'écriture de DataTool ([OWLib](https://github.com/overtools/OWLib), licence MIT, commit `546efa1`, fichier `TankLib/ExportFormats/OverwatchModel.cs`) et de ses notes `owm-formats/`. Quand les deux divergent, **c'est le code d'écriture qui fait foi** : les écarts sont signalés ci-dessous. Aucune ligne de l'add-on Blender io_scene_owm (GPL) n'a été utilisée.

État : `.owmdl` 2.0 pris en charge. `.owmat`, `.owentity`, `.owanimclip` et `.owmap` à venir.

## Conventions communes

- Petit-boutiste partout.
- `string` : longueur en octets codée en LEB128 non signé (format `BinaryWriter.Write(string)` de .NET), puis le texte en UTF-8. Une chaîne absente est écrite comme une longueur nulle.
- `vec2`, `vec3`, `vec4` : 2, 3 ou 4 `f32` consécutifs. `quat` : `x, y, z, w` en `f32`. `rgba` : `r, g, b, a` en `f32`.

## OWMDL 2.0 (modèle)

### En-tête

| Champ | Type | Notes |
| --- | --- | --- |
| version majeure, mineure | `u16`, `u16` | `2`, `0` |
| fichier de « model look » | `string` | souvent vide |
| nom du modèle | `string` | souvent vide |
| GUID du modèle | `u32` | index du GUID seulement |
| nombre d'os | `u16` | 0 si pas de squelette |
| nombre de maillages | `u32` | |
| nombre de points d'attache | `i32` | `uint32` dans les notes, mais écrit en entier signé |

Suivent les os, puis les maillages, puis les points d'attache.

### Os

| Champ | Type | Notes |
| --- | --- | --- |
| nom | `string` | `bone_XXXX` (identifiant hexadécimal) ou `cloth_XXXX` |
| parent | `i16` | `-1` pour une racine ; `uint16` dans les notes |
| translation | `vec3` | pose de référence, **relative au parent**, repère d'origine du jeu |
| échelle | `vec3` | |
| rotation | `vec3` | angles d'Euler en radians : axes **fixes X, puis Y, puis Z**, soit `R = Rz · Ry · Rx` |

Les os ne subissent **pas** le changement d'axes appliqué aux sommets (voir plus bas).

### Maillage

| Champ | Type | Notes |
| --- | --- | --- |
| nom | `string` | `Submesh_<n>.<id matériau en hexadécimal>` |
| matériau | `u64` | identifiant, à relier au `.owmat` |
| nombre d'UV | `u8` | jeux de coordonnées de texture |
| nombre de sommets | `i32` | |
| nombre de triangles | `i32` | **triangles**, pas indices ; « index_count » dans les notes |
| influences par sommet | `u8` | `uint32` dans les notes, mais écrit sur **un octet** |

Puis, dans cet ordre :

1. positions : `vec3` × sommets ;
2. normales : `vec3` × sommets ;
3. tangentes : `vec4` × sommets (`w` = signe de la bitangente) ;
4. UV : pour chaque jeu, `vec2` × sommets ;
5. si influences > 0 : indices d'os, `u16` × influences **pour chaque sommet** (sommet par sommet), `0xFFFF` = aucune ;
6. si influences > 0 : poids, `f32` × influences pour chaque sommet ;
7. couleurs 1 : `rgba` × sommets ;
8. couleurs 2 : `rgba` × sommets ;
9. triangles : `i32` × 3 × triangles.

Les indices d'os pointent dans la liste des os de l'en-tête.

**Changement d'axes.** DataTool convertit les sommets pour Blender (Z vers le haut) : il écrit `(x, -z, y)` pour les positions, les normales et le `xyz` des tangentes. Le repère d'origine se retrouve avec `(x_f, z_f, -y_f)`, qui est aussi le repère du glTF (Y vers le haut). Les os, eux, sont écrits sans conversion, donc directement dans ce repère.

**UV.** DataTool écrit `(u, 1 - v)` pour Blender. Le glTF a son origine en haut à gauche, comme le jeu : on écrit `(u, 1 - v_f)`.

**Point d'attention.** L'en-tête donne le nombre total de triangles, mais DataTool n'écrit que les triangles « à dessiner » du maillage. Si les deux diffèrent, le fichier est incohérent : le lecteur le refuse plutôt que de mal interpréter la suite.

### Points d'attache

| Champ | Type | Notes |
| --- | --- | --- |
| nom | `string` | `hardpoint_XXXX` |
| os | `string` | `bone_XXXX` |
| position | `vec3` | **espace monde** du modèle, sans changement d'axes |
| orientation | `quat` | idem |

## OWMAP 2.x (carte)

Écrit par `DataTool extract-maps`. Les chemins sont relatifs au `.owmap` (séparateur `\` sous Windows, ramené à `/`) ; un chemin qui remonte (`..`) est refusé.

### En-tête

| Champ | Type | Notes |
| --- | --- | --- |
| version majeure, mineure | `u16`, `u16` | 2.x seulement |
| nom | `string` | |
| objets | `u32` | modèles instanciés par groupes |
| détails | `u32` | placements isolés (modèles ou entités) |
| lumières | `u32` | annoncées, pas lues |

### Objets

Pour chaque objet : chemin du `.owmdl` (`string`), nombre de groupes (`u32`), puis pour chaque groupe : chemin du `.owmat` (`string`), nombre de placements (`i32`), puis les placements.

Un placement fait 40 octets : translation `vec3`, échelle `vec3`, rotation `quat` (x, y, z, w). Ils sont dans le repère natif du jeu, celui des sommets d'un `.owmdl` relus : aucune conversion d'axes.

### Détails

Pour chaque détail : chemin du modèle (`string`), chemin du `.owmat` (`string`), puis un placement. Seuls ceux dont le chemin finit par `.owmdl` sont gardés ; les entités (`.owentity`) sont comptées et signalées.

Lumières, sons et effets suivent : ils sont ignorés pour l'instant.

## Conversion d'une carte en glTF

- Un maillage par modèle distinct (lu une seule fois), un nœud par placement : la carte reste instanciée, comme dans le jeu.
- Un modèle manquant ou illisible est signalé et ses placements sont omis ; l'import continue.
- Pas encore de matériaux de carte, de lumières ni de collisions.

## Conversion en glTF (promethee-import v0)

- Un nœud par os (translation, rotation, échelle de la pose de référence), un `skin` dont les matrices de liaison inverses viennent de cette pose.
- Une primitive par maillage DataTool : positions, normales, tangentes, `TEXCOORD_0` et `TEXCOORD_1`, indices `u32`.
- Peau : les **4 influences les plus fortes** par sommet, renormalisées (limite de Bevy et de la plupart des moteurs). Le nombre de sommets touchés par cette réduction est signalé.
- Matériaux : un matériau provisoire par identifiant (`material_<hex>`), en attendant la lecture des `.owmat`.
- Couleurs de sommets et points d'attache : lus et vérifiés, pas encore exportés (signalés).
