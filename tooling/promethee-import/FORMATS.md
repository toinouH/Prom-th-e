# Formats DataTool lus par promethee-import

Spécification rédigée pour Prométhée à partir du code d'écriture de DataTool ([OWLib](https://github.com/overtools/OWLib), licence MIT, commit `546efa1`, fichier `TankLib/ExportFormats/OverwatchModel.cs`) et de ses notes `owm-formats/`. Quand les deux divergent, **c'est le code d'écriture qui fait foi** : les écarts sont signalés ci-dessous. Aucune ligne de l'add-on Blender io_scene_owm (GPL) n'a été utilisée.

État : `.owmdl` 2.0 pris en charge. `.owanimclip` 2.0 lu, pas encore converti (section dédiée en fin de fichier).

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
| lumières | `u32` | lues (extension 1.1, version mineure ≥ 1) |

### Objets

Pour chaque objet : chemin du `.owmdl` (`string`), nombre de groupes (`u32`), puis pour chaque groupe : chemin du `.owmat` (`string`), nombre de placements (`i32`), puis les placements.

Un placement fait 40 octets : translation `vec3`, échelle `vec3`, rotation `quat` (x, y, z, w). Ils sont dans le repère natif du jeu, celui des sommets d'un `.owmdl` relus : aucune conversion d'axes.

### Détails

Pour chaque détail : chemin du modèle (`string`), chemin du `.owmat` (`string`), puis un placement. Seuls ceux dont le chemin finit par `.owmdl` sont gardés ; les entités (`.owentity`) sont comptées et signalées.

### Lumières

Après les détails, pour chaque lumière (68 octets, ordre d'écriture de DataTool) : translation `vec3`, rotation `quat`, genre `u32` (`teLIGHTTYPE` d'OWLib : 0 ponctuelle, 1 « frustum »), angle du cône `f32` (degrés, -1 sans cône), couleur `vec3` (linéaire, dépasse 1), intensité `f32` (notée « GUESS » par OWLib), deux GUID de texture de projection `u64` (0 : aucune). DataTool n'écrit qu'une partie de la structure du jeu (`teMapPlaceableLight`) : ni portée, ni atténuation, ni le sens dans lequel une lumière à cône éclaire. Il n'y a pas de soleil parmi elles.

Les textures de projection sont exportées dans `Textures/<GUID>.dds` à côté de la carte (48 bits bas du GUID, 12 chiffres hexadécimaux). Practice Range 2.26 : 143 lumières, 85 ponctuelles et 58 « frustum », celles-ci presque toutes sans cône (-1) avec une texture de projection (BC7 sRGB 256 × 256 : disques flous, forme de fenêtre).

Sons et effets suivent : ils sont ignorés pour l'instant.

Le second chemin de chaque objet ou détail est celui d'un **model look** (`.owmat`, voir ci-dessous) : l'habillage de ce placement. Un même modèle peut avoir plusieurs habillages dans la carte.

## OWMAT 3.x (matériau, model look)

Écrit à côté des modèles. Les textures sont exportées en DDS avec `--convert-textures-type=dds` : le format d'origine du GPU (BC1, BC4, BC5, BC7…) et ses mipmaps sont conservés.

| Champ | Type | Notes |
| --- | --- | --- |
| version majeure, mineure | `u16`, `u16` | 3.x seulement |
| type | `u32` | 0 = matériau, 1 = model look |

**Model look** (type 1) : nombre d'entrées (`i64`), puis pour chacune l'identifiant de matériau (`u64`, celui que porte un maillage du `.owmdl`) et le chemin du matériau (`string`).

Attention : DataTool écrit ce chemin relatif au **fichier** du model look, pas à son dossier. Dans `Models/<m>/ModelLooks/<l>.owmat`, `..\..\Materials\<x>.owmat` désigne `Models/<m>/Materials/<x>.owmat`. L'importeur essaie d'abord la lecture habituelle (relative au dossier), puis celle-ci, et garde la première qui existe. Les chemins des textures, eux, sont relatifs au dossier du matériau.

**Matériau** (type 0) :

- nombre de textures (`i64`), nombre de paramètres (`i64`), index du shader du jeu (`u32`) ;
- pour chaque texture : chemin (`string`, relatif au matériau) et rôle (`u32`) ;
- pour chaque paramètre : identifiant (`u32`), taille (`i32`), octets. Non lus.

DataTool ne nomme pas les rôles. Ceux établis sur un export de la 2.25 (742 matériaux) :

| Rôle | Formats observés | Interprétation |
| --- | --- | --- |
| `0xAD10F602` | BC1 sRGB, BC7 sRGB | couleur de base (lue) |
| `0x169615AA` | BC5 | normales |
| `0x20AF06CE`, `0xB96FB351` (shader `0x22`) | BC1 linéaire | surface : réflectance puis métal (rouge), brillance (vert) ; voir plus bas |
| `0xC6D17199` | BC4 | occlusion ambiante « baseao » (nom vérifié par son CRC32), lue avec le second jeu d'UV (le premier s'il manque) |
| `0x28AC4354`, `0x220BF945` | BC1 sRGB, BC5 | seconde couche couleur et normales (shader `0x24`) |
| `0x665648E9` | BC1 sRGB, BC7 sRGB | couleur de base du shader `0x22` (sol, terrain) |
| `0x218568E4`, `0xE03234D0` | BC5, BC4 | normales et occlusion ambiante « ao » du shader `0x22` |
| `0x43FD6D66` | BC4 (décalques), BC1 (terrain) | en BC4 sur le shader `0x22` : masque d'opacité des décalques (vérifié sur le mur des sprays du champ de tir : blanc exactement sur les vignettes) |

Le rôle de la couleur de base dépend du shader. La table [`data/base-color-roles.toml`](data/base-color-roles.toml) le donne par shader, avec la source de chaque entrée, et un rôle par défaut (`0xAD10F602`). Rien n'est deviné : un matériau dont le shader n'a pas d'entrée et qui n'a pas le rôle par défaut reste sans texture. L'importeur liste alors, pour chaque shader concerné, les rôles et formats de ses textures, de quoi compléter la table après vérification du rendu. `--roles <fichier>` remplace la table livrée.

## Model look d'un héros

L'en-tête d'un `.owmdl` donne le chemin de son premier model look, relatif au dossier du `.owmdl` (`ModelLooks/<l>.owmat`). L'importeur le lit s'il est présent : les parties du héros reçoivent leurs vrais matériaux et leurs textures de couleur, embarquées en DDS comme pour les cartes. Sinon, matériaux provisoires, un par identifiant. Il faut exporter avec `--convert-textures-type=dds`.

## Conversion d'une carte en glTF

- La géométrie de chaque modèle est écrite une seule fois. Il y a un maillage glTF par couple (modèle, model look), dont les primitives partagent ces accesseurs et ne diffèrent que par le matériau. Il y a un nœud par placement : la carte reste instanciée, comme dans le jeu.
- Chaque matériau qui a une texture de couleur lisible devient un matériau glTF (`baseColorTexture`). La texture DDS est embarquée telle quelle : image `image/vnd-ms.dds` et extension [`MSFT_texture_dds`](https://github.com/KhronosGroup/glTF/tree/main/extensions/2.0/Vendor/MSFT_texture_dds). Le champ `source` de la texture pointe aussi vers le DDS, puisque le paquet n'a pas de PNG de repli.
- Un matériau dont le shader a un masque d'opacité dans la table (`mask`, avec son format `mask_format`) et qui a cette texture au bon format embarque aussi le masque : `alphaMode` vaut `MASK` et `extras.owOpacityTexture` donne l'index de la texture du masque (l'alpha ne vient pas de la texture de couleur, d'où cette extension maison). Le client combine couleur et masque une fois par matériau et ne dessine pas les pixels sous 50 %.
- Un modèle, un model look, un matériau ou une texture manquants ou illisibles sont signalés ; la partie concernée reste en couleur unie et l'import continue.
- Matériaux à deux couches : si la table donne une seconde couche (`layer`) au shader, sa texture est embarquée et notée `extras.owLayerTexture`. L'alpha des couleurs de sommet (`COLOR_0`) mêle les deux couches (1 : couleur de base, 0 : seconde couche) ; le client affiche pour l'instant la couche la plus sombre (l'autre est, sur la carte essayée, une couche presque blanche commune au shader).
- Entités (`.owentity`, format décrit dans `src/owentity.rs`) : placées comme les autres modèles, avec le modèle et le model look de l'entité (`Models/<modèle>/<modèle>.owmdl`, `ModelLooks/<look>.owmat`). Les enfants ne sont pas placés sur une carte ; ceux d'un héros donnent son arme (voir plus bas).
- Volumes de collision : les surfaces invisibles en jeu (étiquetées « Player Only », « No Walk », « No Grapple » sur leur texture) sont reconnues à leur texture de couleur, d'après [`data/collision-volumes.toml`](data/collision-volumes.toml). Leur matériau glTF porte `extras.owVolume` (bits des règles). Le client les masque ; la collision les garde avec leurs règles.
- La géométrie de collision est tirée du `.glb` produit : tous les triangles de toutes les instances, dans le repère de la carte, avec les sommets identiques fusionnés. Elle est écrite dans `collision.bin` du paquet (format `PCOL` v2, décrit dans `crates/sim/src/collision.rs`), avec les règles de chaque triangle : une surface « No Walk » ne se tient pas, on y glisse. Le client et les serveurs reconstruisent la même hiérarchie de boîtes au chargement.
- Occlusion ambiante : la texture BC4 au rôle `0xC6D17199` (« baseao ») ou `0xE03234D0` (« ao ») devient l'`occlusionTexture` du matériau. « baseao » est lue avec le second jeu d'UV (`texCoord` 1) : c'est une occlusion précalculée par modèle, dépliée sans répétition. Un maillage sans second jeu lit le premier (repli du chargeur de Prométhée). « ao » est lue avec le premier jeu (`texCoord` 0). Mesuré sur le Practice Range 2.26 par l'accord aux coutures (deux sommets à la même position doivent lire la même valeur) : pour « baseao » du shader `0x21`, écart moyen de 78 sur 255 avec le premier jeu (88 au hasard), 19 avec le second. Les BC1 sRGB 8 × 8 du même rôle sont des textures de remplissage, écartées.
- Lumières : extension standard [`KHR_lights_punctual`](https://github.com/KhronosGroup/glTF/tree/main/extensions/2.0/Khronos/KHR_lights_punctual), un nœud par lumière (position, rotation du jeu). Les valeurs du jeu sont gardées telles quelles en extras (`owKind`, `owFov`, `owColor`, `owIntensity`), la texture de projection est embarquée (`owProjection`). Le type glTF est `spot` pour une lumière « frustum » avec un cône (demi-angle = angle du jeu / 2, à confirmer), sinon `point`. Couleur glTF : celle du jeu divisée par sa plus forte composante, reportée dans l'intensité. Le sens d'éclairage d'une lumière à cône n'est pas connu : glTF la fait éclairer vers -Z local.
- Relief : la texture BC5 au rôle `0x169615AA`, sinon `0x218568E4`, devient la `normalTexture` du matériau (premier jeu d'UV). BC5 ne garde que X et Y : le lecteur reconstruit Z, contrairement à ce que prévoit glTF. Mesuré sur le Practice Range 2.26 : les tangentes de DataTool suivent U du premier jeu (cosinus moyen 0,97), et leur bitangente le haut de la texture (0,95). Le vert pointe vers le haut, comme en glTF : un relief est une surface continue, donc ses pentes en X et en Y doivent s'accorder (rotationnel nul) ; c'est le cas avec cette convention pour 307 textures sur 340, et avec la convention inverse pour une seule. Les normales de la seconde couche (`0x220BF945`) ne sont pas encore lues.
- Surface : la texture BC1 linéaire au rôle `0x20AF06CE`, sinon `0xB96FB351`, est embarquée et notée `extras.owSurfaceTexture` (sa disposition n'est pas celle de `metallicRoughnessTexture`). Observé sur le Practice Range 2.26 : le rouge vaut 0,5 presque partout et 1 exactement sur les pièces de métal nu ; le vert est clair sur les écrans, avec des traces de doigts sombres, sombre dans les joints et les rainures ; le bleu répète le vert. La neige a un rouge de 0,26 et un vert presque nul semé de points clairs. Lu ainsi : réflectance = 0,08 × rouge jusqu'à 0,5 (4 % à 0,5 ; la neige donne 2 %, la valeur de la glace), métal au-delà ; rugosité = 1 − vert. L'échelle exacte du jeu n'est pas connue.

## Conversion en glTF (promethee-import v0)

- Un nœud par os (translation, rotation, échelle de la pose de référence), un `skin` dont les matrices de liaison inverses viennent de cette pose.
- Une primitive par maillage DataTool : positions, normales, tangentes, `TEXCOORD_0` et `TEXCOORD_1`, indices `u32`.
- Peau : les **4 influences les plus fortes** par sommet, renormalisées (limite de Bevy et de la plupart des moteurs). Le nombre de sommets touchés par cette réduction est signalé.
- Matériaux : un matériau provisoire par identifiant (`material_<hex>`), en attendant la lecture des `.owmat`.
- Points d'attache : exportés comme des nœuds glTF portés par leur os (`hardpoint_XXXX`).
- Arme et bras d'un héros : cherchés dans les entités exportées avec lui. `Gameplay3P` et `Gameplay1P` donnent l'arme (l'enfant accroché à `hardpoint_000A`), et `Gameplay1P` le modèle des bras. Le paquet les reçoit dans `weapon.glb` et `arms.glb`. Certaines animations d'arme placent aussi l'arme entière par rapport aux pieds du héros : le client ignore cette part.
- Rôle des animations : les fichiers n'ont que des numéros, [`src/recognize.rs`](src/recognize.rs) retrouve leur rôle d'après leur contenu. Courses et marches accroupies : vitesse des pieds posés, direction et hauteur du bassin. Arrêts : la pose en joue, pieds au sol, où commencent et finissent le plus d'animations (16 pour Tracer, 28 pour Soldat 76) ; à défaut, une pose tenue. Celle de Tracer n'existe que comme début d'autres animations : seule sa première image est prise. Sa pose tenue (`53`, pistolets baissés et croisés) ne sert à aucune autre. Sauts : voir plus bas. Rechargements : même durée pour le corps, les bras et l'arme. Tirs : couche où les mains reculent dans l'axe de l'arme, puis reviennent. [`data/animations.toml`](data/animations.toml) ne garde que les exceptions. Mesuré sur la 2.26 : pour Soldat 76, hors sauts, les animations choisies à la main sont retrouvées, à deux variantes presque pareilles près ; pour Tracer, aucune n'est donnée à la main. Une couche qui déplace le point visé par la caméra (`hardpoint_000F`) n'est pas un tir : c'est le cas du Blink (`4BB`, `6AA`…). Sauf si le recul est à son maximum dès la première image : c'est le tir de Tracer (`F8`, et ses variantes `194` à `196`), qui recule tout de 11 cm puis revient en 0,07 s.
- Rejoué à chaque balle (0,05 s), le tir se fond dans le suivant. Vérifié sur une vidéo du jeu : les pistolets reculent d'environ 5 cm en une à deux images de vidéo, y oscillent pendant la rafale, puis reviennent. Le client fait cette moyenne sur 0,035 s, seule valeur tirée de la vidéo et non des fichiers. Sa caméra ne suit pas l'œil des bras, qui recule avec eux. Aucun tir n'est reconnu pour le corps de Tracer.
- Vue à la première personne : le jeu dessine les bras et l'arme avec un champ de vision plus étroit que le décor. Il est dans la fiche `STUFirstPersonComponent` du héros (`m_4B75D84E`), que lit [`stu-dump`](../stu-dump/) : 50° (vertical) pour Tracer et Soldat 76, ce que confirment des images du jeu. Les places des bras et de l'arme viennent des fichiers, sans correction.
- DataTool n'écrit pas les effets de chaque animation (`.oweffect` : son, éclair au canon), qui diraient laquelle est le tir.
- Armes tenues en double : une dans chaque main (`hardpoint_000A` à droite, `hardpoint_000B` à gauche). Leur rechargement à la première personne les place dans le repère des bras ; l'importeur les ramène dans celui de la main.
- Couches d'animation (numéros sous `Animations/4/`, `[model.layers]` de `data/animations.toml`) : leurs valeurs sont relatives à la pose de l'os (`rotation finale = pose × couche`, `position finale = pose + couche`). Elles sont exportées par-dessus la première image de l'arrêt.
- Effets (`data/effects.toml`) : écrans de l'arme (plein et vide), textures de la balle et de l'éclair au canon, projectile (`rocket.glb`). DataTool n'écrit pas l'assemblage des effets (issue #5).
- Animations faites pour un autre corps (la marche accroupie est commune aux héros) : reconnues à la longueur des cuisses et des tibias, puis adaptées. Les pieds gardent leur trajectoire, les os ont les longueurs du modèle. Les marches accroupies de Soldat 76 ont même les bras de Tracer : quand les mains ne sont pas l'une par rapport à l'autre comme dans la course, le buste et les bras viennent de la course dans la même direction (chez Tracer, course et marche accroupie ont les mêmes).
- Couleurs de sommets : lues et vérifiées, pas encore exportées (signalées).

## OWANIMCLIP 2.0 (animation)

D'après `TankLib/ExportFormats/OverwatchAnimationClip.cs` (OWLib, MIT, commit `7832b6e`).

| Champ | Type | Notes |
| --- | --- | --- |
| version majeure, mineure | `u16`, `u16` | `2`, `0` |
| nombre d'os | `i32` | |
| images par seconde | `f32` | |
| nombre d'images | `i32` | durée × images par seconde + 1 |

Puis, pour chaque os : nom (`string`, `bone_XXXX` comme dans le `.owmdl`), nombre de pistes (`i32`), et par piste : type (`u32` : 0 position, 1 rotation, 2 échelle), nombre de clés (`i32`), nombre de composantes (`i32` : 3, ou 4 pour une rotation), puis les clés : image (`i32`) et valeurs (`f32`, quaternion en `x, y, z, w`).

- Une piste vide n'est pas écrite. Les clés ne sont pas forcément dans l'ordre.
- Les fichiers sont rangés par `Animations/<priorité>/<groupe>/<index>.owanimclip` : aucun nom ne dit ce que montre l'animation.
- `promethee-import --clips <dossier> [modèle.owmdl]` décrit toutes celles d'un dossier.
- Saut : le jeu en a un par direction de départ, et un sur place (Soldat 76 en a aussi en sprint). Chacun est une chaîne de trois fichiers aux numéros voisins : impulsion (0,10 s), envol (0,47 s, les jambes se replient) et chute (deux images, tenue). L'envol se reconnaît à ses jambes qui se replient, sa chute à la pose qui le continue, sa direction au côté où traînent les jambes au départ. L'impulsion n'est pas utilisée. Les hauteurs changent d'un héros à l'autre ; l'importeur remet le bassin à sa hauteur debout, c'est la simulation qui élève le corps. Le jeu allonge aussi le buste en chute (26 % pour Tracer, 30 % pour Soldat 76 sur place) ; l'importeur lui rend sa longueur de l'arrêt. Les poses en l'air du dossier `0/60` (`138A`, `269F`…) ne font pas partie de cette chaîne ; leur emploi n'est pas connu.
- Rampes de couleur (DXGI 10, RGBA16F, 256 × 1) : elles colorent les images grises des effets selon leur luminosité. Le premier nombre semble être l'opacité, les trois suivants la couleur. Tracer a chaque effet en bleu et en orange (sans doute l'équipe adverse).

## Export de `stu-dump` (capacités)

Lu par `--logic` et `--abilities` ([`abilities.rs`](src/abilities.rs)). Fichiers utiles :

- `.09E`, fiche d'une capacité : `m_name`, `m_category`, `m_logicalButton` (touche, `.096`), `m_13EF906E` (statistique du temps de recharge) et `m_51A1774F`, les lignes montrées au joueur. Une ligne a un texte à trous (`m_description`, `|Rfn%1$s:N1; m`) et ses statistiques (`m_0230ACA2`), ou un affichage (`m_37A4BBD9` : arguments `m_367CCBF5`, texte `m_6C54C35C`), parfois soumis à condition (valeur par défaut dans `m_A53100D5`). L'unité est ce qui suit le trou.
- `.130`, statistique : la valeur est `m_3E5360A1`. Une valeur calculée par une formule n'est pas lue.
- `.01B`, graphe : seuls comptent les types de ses nœuds et les capacités qu'il cite. Il est parcouru comme un texte : ses objets s'emboîtent trop profond pour un lecteur JSON ordinaire.

### Tables d'animations (`.021`)

Lues par `--logic` pour les capacités ([`moves.rs`](src/moves.rs)). Une entité (`.003`) a un modèle (`m_model`) et une table (`m_animBlendTreeSet`). Le corps, les bras et l'arme ont chacun la leur.

- `m_0F898B40` : les alias, un par entrée de `m_blendTreeItems`. Un alias est l'index d'un `.014`, le même pour tous les héros (1 arrêt, 5 course, 6 saut, 0x55 et 0x56 accroupi…) ; ceux dont le bit de poids fort est mis sont propres à la table.
- Une entrée : son arbre (`m_C0214513`, `.020`), ses animations à leur place dans l'arbre (`m_F6E6D4B1.m_5AD927D3`, `.006` ; sinon `m_gameData.m_animDatas[].m_animationID`), et celle qui s'enchaîne à la fin (`m_onFinished.m_slotAnims`).
- Un graphe joue une animation par son alias (`STUStatescriptStateAnim`) : capacité → graphe → alias → fichier, sans rien deviner.

Les arbres sont partagés entre les héros : la place dans la liste a le même sens partout.

- arbre `02`, déplacements : 0 avant, 1 avant-droite, 2 droite, 3 arrière-droite, 4 arrière, 5 arrière-gauche, 6 gauche, 7 avant-gauche ;
- arbre `05`, sauts : 0 à 8 impulsion, 9 à 17 envol, 18 à 26 chute, 27 à 35 atterrissage (huit directions dans le même ordre, puis sur place) ;
- arbre `0F`, bras : 0 course, 1 arrêt ; arbre `10`, tirs ; arbre `09`, rechargement ;
- arbre `0C` (nœud `STUAnimNode_Strafe`) : 0 avant, 1 droite, 2 arrière, 3 gauche, à superposer. Déduit du point de visée, qui retarde sur le mouvement dans les quatre.

Pour Soldat 76 et Tracer, ces tables confirment les rôles que `recognize.rs` déduit du mouvement ; elles ne les remplacent pas encore.

### Effets (`.00D`), pas lus

DataTool en connaît la structure (moments, durées, modèles, matériaux). Les blocs qu'il ne lit pas sont simples : `ECCV` est une courbe (décalage des valeurs, décalage des moments, nombre de points, puis des quadruplets), que `ECTR` numérote. On y trouve des couleurs, des tailles et des durées. Quel composant lit quelle courbe n'est pas encore démêlé.
