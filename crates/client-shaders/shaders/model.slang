// SPDX-License-Identifier: MIT
// Modèle de héros ou de carte : couleur de base = couleur du sommet ×
// couleur de l'instance × texture de couleur, puis éclairage :
// - un soleil (lumière directionnelle), avec son ombre si elle est active ;
// - une ambiance hémisphérique, assombrie par l'occlusion ambiante du
//   matériau ;
// - les lumières de la carte les plus utiles à la vue (au plus
//   MAX_LIGHTS), ponctuelles ou à cône, avec leur texture de projection.
//
// Les textures de couleur et d'occlusion sont rangées dans des tableaux
// (une catégorie par format et taille) : chaque instance donne la couche à
// lire dans le tableau lié pour son lot. Une partie sans texture lit une
// couche blanche.

import pose;

// Largeur de la texture des lumières (`DATA_WIDTH` de `lighting.rs`).
static const int LIGHT_DATA_WIDTH = 1024;
// Le dernier nombre de la couleur d'une lumière : couche + 1 de projection,
// plus LAYER_LIMIT × (numéro + 1 de sa carte d'ombre).
static const float LAYER_LIMIT = 256.0;
// Cartes d'ombre des lampes (`SIDE`, `BORDER`, `COLUMNS` et `WIDE` de `lamps.rs`).
static const float LAMP_SIDE = 128.0;
static const float LAMP_BORDER = 2.0;
static const float LAMP_COLUMNS = 15.0;
static const float LAMP_WIDE = 0.57735;

struct FrameParams
{
    // Matrice vue-projection en colonnes : on évite toute question de
    // disposition des matrices entre Slang, naga et les backends.
    float4 viewProjCol0;
    float4 viewProjCol1;
    float4 viewProjCol2;
    float4 viewProjCol3;
    // Direction vers le soleil (xyz, normalisée) ; w = 1 si son ombre est
    // calculée.
    float4 lightDirection;
    // Couleur du soleil (rgb) ; w = intensité de l'ambiance.
    float4 lightColor;
    // Position de l'œil (xyz) ; w = avancée des décalques vers l'œil, en
    // mètres.
    float4 eye;
    // x = force de l'occlusion ambiante (0 : ignorée), z = taille d'un texel
    // de la carte d'ombre (0..1) ; y et w réservés.
    float4 settings;
    // Par zone d'ombre, de la plus proche à la plus large : décalage le long
    // de la normale contre l'acné d'ombre, en mètres.
    float4 shadowOffsets;
    // Vue-projection du soleil pour chaque zone, en colonnes (4 par zone).
    float4 shadowCols[16];
    // Grille des lumières de la carte : coin (xyz), 1 / côté d'une case (w).
    float4 lightGrid;
    // Nombre de cases (xyz) ; w = premier texel des cases dans `lightData`
    // (0 : pas de lumière).
    float4 lightGridSize;
    // Sondes de ciel : première sonde (xyz), 1 / écart entre deux (w).
    float4 skyGrid;
    // Nombre de sondes (xyz) ; w = part de l'ambiance gardée sans ciel
    // visible (1 : sondes ignorées).
    float4 skyGridSize;
};

[[vk::binding(0, 0)]] ConstantBuffer<FrameParams> frame;
// Textures de projection des lumières (une couche chacune).
[[vk::binding(1, 0)]] Texture2DArray<float4> projections;
[[vk::binding(2, 0)]] SamplerState projectionSampler;
// Carte d'ombre du soleil (profondeur) et sa comparaison.
[[vk::binding(3, 0)]] Texture2DArray<float> shadowMap;
[[vk::binding(4, 0)]] SamplerComparisonState shadowSampler;
// Lumières de la carte et grille, rangées à la suite (voir `LightGrid` dans
// `lighting.rs`) :
// - par lumière, 4 texels : position (xyz) et 1 / portée² ; couleur ×
//   intensité (rgb) et couche + 1 de la texture de projection (0 : aucune) ;
//   sens d'éclairage d'un cône (xyz) et 1 / tan(demi-angle) (0 :
//   ponctuelle) ; haut de la projection (xyz) et cosinus du demi-angle ;
// - par case, 1 texel : premier texel de sa liste, nombre de lumières ;
// - les listes : 4 numéros de lumière par texel.
[[vk::binding(5, 0)]] Texture2D<float4> lightData;

// Sondes de ciel (voir `sky.rs`) : direction moyenne (xyz) et part (w) des
// rayons libres vers le ciel.
[[vk::binding(6, 0)]] Texture3D<float4> skyProbes;

// Ombres des lampes (voir `lamps.rs`) : distance au premier obstacle, une
// carte par lampe, côte à côte. Chaque texel porte aussi ses voisins : lui, à
// droite, dessous, dessous à droite.
[[vk::binding(7, 0)]] Texture2D<float4> lampShadows;

// Tableau de textures de couleur du lot (groupe 1).
[[vk::binding(0, 1)]] Texture2DArray<float4> baseColors;
[[vk::binding(1, 1)]] SamplerState baseColorSampler;

// Tableau de textures d'occlusion du lot (groupe 2, canal rouge).
[[vk::binding(0, 2)]] Texture2DArray<float4> occlusions;
[[vk::binding(1, 2)]] SamplerState occlusionSampler;

// Tableau de textures de normales du lot (groupe 3, canaux rouge et vert).
[[vk::binding(0, 3)]] Texture2DArray<float4> reliefs;
[[vk::binding(1, 3)]] SamplerState reliefSampler;
// Tableau de textures de surface du lot : rouge = réflectance (0 à 0,5) puis
// métal (0,5 à 1), vert = brillance (1 : lisse).
[[vk::binding(2, 3)]] Texture2DArray<float4> surfaces;

// Niveaux de reflets, un point d'entrée chacun : ce qu'un niveau n'utilise
// pas n'est pas dans son shader.
static const int REFLECT_OFF = 0;
// Reflet du soleil, et du ciel et du sol.
static const int REFLECT_SIMPLE = 1;
// + reflet des lumières de la carte.
static const int REFLECT_MEDIUM = 2;
// Comme le précédent avec la formule de Blinn-Phong, pour comparer.
static const int REFLECT_BLINN = 3;

// Poses des personnages animés : une ligne par personnage.
[[vk::binding(8, 0)]] Texture2D<float4> poses;

// Ligne `row` de la matrice mêlée d'un sommet.
float4 poseRow(PoseWeights p, int row)
{
    return poses.Load(int3(p.columns.x + row, p.row, 0)) * p.weights.x
        + poses.Load(int3(p.columns.y + row, p.row, 0)) * p.weights.y
        + poses.Load(int3(p.columns.z + row, p.row, 0)) * p.weights.z;
}

struct VertexInput
{
    [[vk::location(0)]] float3 position : POSITION;
    [[vk::location(1)]] float3 normal : NORMAL;
    [[vk::location(2)]] float3 color : COLOR;
    [[vk::location(3)]] float2 uv : TEXCOORD0;
    // Alpha de la couleur de sommets : poids d'une couche superposée.
    [[vk::location(9)]] float weight : WEIGHT;
    // Second jeu de coordonnées (occlusion de certains matériaux), ou
    // matrices et poids d'un personnage animé.
    [[vk::location(12)]] float2 uv1 : TEXCOORD1;
    // Tangente (xyz) et sens de la bitangente (w) ; nulle : pas de relief.
    [[vk::location(13)]] float4 tangent : TANGENT;
    // Par instance : matrice modèle en colonnes (sans échelle non uniforme ;
    // le w de la première : numéro de pose + 1 d'un personnage animé ; celui
    // de la deuxième : agrandissement à l'écran, 0 pour aucun),
    // couleur du matériau et couche de sa texture.
    [[vk::location(4)]] float4 modelCol0 : MODEL0;
    [[vk::location(5)]] float4 modelCol1 : MODEL1;
    [[vk::location(6)]] float4 modelCol2 : MODEL2;
    [[vk::location(7)]] float4 modelCol3 : MODEL3;
    // rgb = couleur, a = couche (entier exact en flottant).
    [[vk::location(8)]] float4 material : MATERIAL;
    // x = seuil de découpe par l'alpha de la texture (0 : pas de découpe) ;
    // y = opacité d'une vitre (0 : alpha des sommets) ;
    // z = couche + 1 d'une seconde couleur mêlée selon l'alpha des sommets
    // (0 : aucune) ; w = sortie : 0 opaque, 1 mélangée (alpha prémultiplié),
    // 2 additive.
    [[vk::location(10)]] float4 options : OPTIONS;
    // x = couche de la texture d'occlusion, y = 1 si elle lit le second jeu
    // de coordonnées ; z = couche + 1 de la texture de normales (0 : aucune) ;
    // w = couche + 1 de la texture de surface (0 : mate).
    [[vk::location(11)]] float4 shading : SHADING;
};

struct VertexOutput
{
    float4 position : SV_Position;
    float3 world : WORLD;
    float3 normal : NORMAL;
    float3 color : COLOR;
    float2 uv : TEXCOORD0;
    float2 occlusionUv : TEXCOORD1;
    // Couche du tableau de textures : constante par instance, transmise sans
    // interpolation. Interpolée, elle vaut 2,9999999 sur certains pixels,
    // et la conversion en indice de couche (troncature dans la traduction
    // de naga) lit alors la couche voisine : des traits d'une autre
    // texture en travers de la surface.
    nointerpolation float layer : LAYER;
    nointerpolation float cutoff : CUTOFF;
    nointerpolation float second : SECOND;
    nointerpolation float opacity : OPACITY;
    nointerpolation float additive : ADDITIVE;
    // Couche d'occlusion ; couches + 1 de relief et de surface.
    nointerpolation float3 shading : SHADING;
    float4 tangent : TANGENT;
    float weight : WEIGHT;
};

[shader("vertex")]
VertexOutput vertexMain(VertexInput input)
{
    VertexOutput output;
    float3 position = input.position;
    float3 normal = input.normal;
    float3 tangent = input.tangent.xyz;
    if (input.modelCol0.w > 0.5)
    {
        PoseWeights p = poseWeights(input.uv1, input.modelCol0.w - 1.0);
        float4 row0 = poseRow(p, 0);
        float4 row1 = poseRow(p, 1);
        float4 row2 = poseRow(p, 2);
        float4 at = float4(position, 1.0);
        position = float3(dot(row0, at), dot(row1, at), dot(row2, at));
        normal = float3(dot(row0.xyz, normal), dot(row1.xyz, normal), dot(row2.xyz, normal));
        tangent = float3(dot(row0.xyz, tangent), dot(row1.xyz, tangent), dot(row2.xyz, tangent));
    }
    float4 world = float4(input.modelCol0.xyz * position.x
        + input.modelCol1.xyz * position.y
        + input.modelCol2.xyz * position.z
        + input.modelCol3.xyz, 1.0);
    output.normal = input.modelCol0.xyz * normal.x
        + input.modelCol1.xyz * normal.y
        + input.modelCol2.xyz * normal.z;
    // Une instance en miroir retourne la bitangente.
    float mirror = dot(cross(input.modelCol0.xyz, input.modelCol1.xyz), input.modelCol2.xyz) < 0.0 ? -1.0 : 1.0;
    output.tangent = float4(input.modelCol0.xyz * tangent.x
        + input.modelCol1.xyz * tangent.y
        + input.modelCol2.xyz * tangent.z, input.tangent.w * mirror);
    // Position éclairée : celle de la surface, avant l'avancée des
    // décalques (qui ne change que leur profondeur).
    output.world = world.xyz;
    // Décalques et couches superposées (sortie mélangée, hors vitres) :
    // avancés vers l'œil le long du rayon de vue. Leur place à l'écran ne
    // change pas, seule leur profondeur : ils restent au-dessus d'un sol
    // un peu plus haut qu'eux par endroits, de près comme de loin (un
    // décalage de profondeur fixe ne suffit plus de près).
    if (input.options.w > 0.5 && input.options.w < 1.5 && input.options.y <= 0.0)
    {
        float3 ray = world.xyz - frame.eye.xyz;
        float distance = max(length(ray), 1e-3);
        world.xyz -= ray * min(frame.eye.w / distance, 0.5);
    }
    output.position = frame.viewProjCol0 * world.x
        + frame.viewProjCol1 * world.y
        + frame.viewProjCol2 * world.z
        + frame.viewProjCol3 * world.w;
    // Mains et arme du joueur : un champ de vision plus étroit que le décor.
    if (input.modelCol1.w > 0.0)
        output.position.xy *= input.modelCol1.w;
    output.color = input.color * input.material.rgb;
    output.uv = input.uv;
    output.occlusionUv = input.shading.y > 0.5 ? input.uv1 : input.uv;
    output.layer = input.material.a;
    output.cutoff = input.options.x;
    output.second = input.options.z;
    output.opacity = input.options.y;
    output.additive = input.options.w;
    output.shading = float3(input.shading.x, input.shading.z, input.shading.w);
    output.weight = input.weight;
    return output;
}

// Place d'un point dans la zone d'ombre `zone` : xy de -1 à 1, z profondeur.
float3 shadowPlace(int zone, float3 world, float3 normal, float offset)
{
    float3 p = world + normal * offset;
    return (frame.shadowCols[zone * 4] * p.x
        + frame.shadowCols[zone * 4 + 1] * p.y
        + frame.shadowCols[zone * 4 + 2] * p.z
        + frame.shadowCols[zone * 4 + 3]).xyz;
}

// Distance au centre de la zone : 1 sur ses bords.
float shadowEdge(float3 place)
{
    return max(abs(place.x), abs(place.y));
}

// Quatre comparaisons autour du point (bords adoucis), dans la couche de
// la carte d'ombre réservée à la zone.
float shadowTaps(float zone, float3 place)
{
    float2 uv = float2(place.x * 0.5 + 0.5, 0.5 - place.y * 0.5);
    float depth = saturate(place.z);
    float texel = frame.settings.z;
    float sum = shadowMap.SampleCmpLevelZero(shadowSampler, float3(uv + float2(-0.5, -0.5) * texel, zone), depth)
        + shadowMap.SampleCmpLevelZero(shadowSampler, float3(uv + float2(0.5, -0.5) * texel, zone), depth)
        + shadowMap.SampleCmpLevelZero(shadowSampler, float3(uv + float2(-0.5, 0.5) * texel, zone), depth)
        + shadowMap.SampleCmpLevelZero(shadowSampler, float3(uv + float2(0.5, 0.5) * texel, zone), depth);
    return sum * 0.25;
}

// Part du soleil qui atteint `world` (1 : éclairé, 0 : à l'ombre). La plus
// petite zone qui contient le point, fondue vers la suivante près de son
// bord ; au-delà de la dernière : éclairé.
float sunVisibility(float3 world, float3 normal)
{
    if (frame.lightDirection.w < 0.5)
        return 1.0;
    float3 p0 = shadowPlace(0, world, normal, frame.shadowOffsets.x);
    float3 p1 = shadowPlace(1, world, normal, frame.shadowOffsets.y);
    float3 p2 = shadowPlace(2, world, normal, frame.shadowOffsets.z);
    float3 p3 = shadowPlace(3, world, normal, frame.shadowOffsets.w);
    float3 near = p3;
    float3 next = p3;
    float nearZone = 3.0;
    float nextZone = 3.0;
    float beyond = 1.0;
    if (shadowEdge(p0) < 0.95)
    {
        near = p0;
        nearZone = 0.0;
        next = p1;
        nextZone = 1.0;
        beyond = 0.0;
    }
    else if (shadowEdge(p1) < 0.95)
    {
        near = p1;
        nearZone = 1.0;
        next = p2;
        nextZone = 2.0;
        beyond = 0.0;
    }
    else if (shadowEdge(p2) < 0.95)
    {
        near = p2;
        nearZone = 2.0;
        beyond = 0.0;
    }
    float edge = shadowEdge(near);
    if (edge >= 0.95)
        return 1.0;
    float visible = shadowTaps(nearZone, near);
    float blend = smoothstep(0.8, 0.95, edge);
    float other = beyond > 0.5 ? 1.0 : shadowTaps(nextZone, next);
    return lerp(visible, other, blend);
}

// Somme des lumières de la carte, en variable globale plutôt que locale :
// la traduction GLSL de naga calculait l'apport d'une lumière locale à la
// boucle après avoir avancé son indice (celui de la lumière suivante lu,
// somme vide sous OpenGL). Pas de `break` ni de `continue` non plus : avec
// eux, la somme était vide sous Vulkan (essais de décembre 2026).
static float3 lightSum;
// De même, somme de leurs reflets.
static float3 lightGloss;

float4 lightTexel(int index)
{
    uint place = uint(index);
    return lightData.Load(int3(int(place % LIGHT_DATA_WIDTH), int(place / LIGHT_DATA_WIDTH), 0));
}

// Reflet d'une lumière venue de `toward`, à multiplier par la réflectance et
// par la lumière reçue (sans division par pi, comme la part diffuse).
// GGX simplifié : la visibilité et Fresnel sont approchés ensemble par
// l'angle entre la lumière et la bissectrice.
float glossLobe<let MODE : int>(float3 normal, float3 view, float3 toward, float rough)
{
    float3 middle = normalize(view + toward);
    float facing = saturate(dot(normal, middle));
    float width = rough * rough;
    if (MODE == REFLECT_BLINN)
    {
        float power = max(2.0 / (width * width) - 2.0, 1.0);
        return (power + 2.0) * 0.125 * pow(max(facing, 1e-3), power);
    }
    else
    {
        float grazing = saturate(dot(toward, middle));
        float width2 = width * width;
        float d = facing * facing * (width2 - 1.0) + 1.0;
        return width2 / (d * d * max(grazing * grazing, 0.1) * (width * 4.0 + 2.0));
    }
}

// Part de la lumière ambiante réfléchie : approximation analytique de
// l'intégrale de GGX (B. Karis, « Physically Based Shading on Mobile »).
float3 ambientReflectance(float3 f0, float rough, float facing)
{
    float4 r = rough * float4(-1.0, -0.0275, -0.572, 0.022) + float4(1.0, 0.0425, 1.04, -0.04);
    float a = min(r.x * r.x, exp2(-9.28 * facing)) * r.x + r.y;
    float2 scale = float2(-1.04, 1.04) * a + r.zw;
    return f0 * scale.x + scale.y;
}

// Place (-1 à 1) d'une direction depuis une lampe, dépliée sur un octaèdre :
// le bas au centre (`fold` de `lamps.rs`).
float2 lampFold(float3 d)
{
    d /= abs(d.x) + abs(d.y) + abs(d.z);
    float2 side = float2(d.x < 0.0 ? -1.0 : 1.0, d.z < 0.0 ? -1.0 : 1.0);
    return d.y > 0.0 ? (1.0 - abs(d.zx)) * side : d.xz;
}

// Poids d'une courbe lissée (B-spline cubique) pour quatre texels voisins ;
// `part` : avancée entre les deux du milieu, de 0 à 1.
float4 smoothWeights(float part)
{
    float rest = 1.0 - part;
    float part2 = part * part;
    float rest2 = rest * rest;
    return float4(
        rest2 * rest,
        4.0 - 6.0 * part2 + 3.0 * part2 * part,
        4.0 - 6.0 * rest2 + 3.0 * rest2 * rest,
        part2 * part) / 6.0;
}

// Part d'une lampe qui atteint un point à `distance`, vu à la place `spot`
// (-1 à 1) de sa carte d'ombre `map`. Chaque texel est comparé avant d'être
// mêlé aux autres : une moyenne de distances, elle, invente des obstacles
// entre deux profondeurs et découpe le bord en pointes. Seize texels, en
// quatre lectures.
float lampVisibility(float map, float2 spot, float distance, float facing)
{
    // Au bord, les voisins sont dans la bordure de la carte.
    float2 texel = clamp((spot * 0.5 + 0.5) * LAMP_SIDE - 0.5, -0.5, LAMP_SIDE - 0.5);
    float2 first = floor(texel);
    float4 across = smoothWeights(texel.x - first.x);
    float4 down = smoothWeights(texel.y - first.y);
    float row = floor(map / LAMP_COLUMNS);
    int2 corner = int2(float2(map - row * LAMP_COLUMNS, row) * (LAMP_SIDE + 2.0 * LAMP_BORDER) + LAMP_BORDER + first) - 1;
    float slack = 0.06 + distance * 0.03 / max(facing, 0.2);
    float scale = 1.0 / slack;
    float offset = 1.0 - distance * scale;
    float4 a = saturate(lampShadows.Load(int3(corner, 0)) * scale + offset);
    float4 b = saturate(lampShadows.Load(int3(corner + int2(2, 0), 0)) * scale + offset);
    float4 c = saturate(lampShadows.Load(int3(corner + int2(0, 2), 0)) * scale + offset);
    float4 d = saturate(lampShadows.Load(int3(corner + int2(2, 2), 0)) * scale + offset);
    float4 rows = float4(
        dot(float4(a.xy, b.xy), across),
        dot(float4(a.zw, b.zw), across),
        dot(float4(c.xy, d.xy), across),
        dot(float4(c.zw, d.zw), across));
    return dot(rows, down);
}

// Lumières de la carte reçues par `world` : toutes celles dont la portée
// touche la case du point, où que soit la caméra.
float3 mapLights<let MODE : int>(float3 world, float3 normal, float3 view, float rough)
{
    lightSum = float3(0.0, 0.0, 0.0);
    lightGloss = float3(0.0, 0.0, 0.0);
    float3 place = floor((world - frame.lightGrid.xyz) * frame.lightGrid.w);
    float3 size = frame.lightGridSize.xyz;
    if (any(place < 0.0) || any(place >= size))
        return lightSum;
    int cell = int(place.x) + int(size.x) * (int(place.y) + int(size.y) * int(place.z));
    float4 list = lightTexel(int(frame.lightGridSize.w) + cell);
    int first = int(list.x);
    int count = int(list.y);
    for (int i = 0; i < count; i++)
    {
        float4 four = lightTexel(first + i / 4);
        int rank = i % 4;
        float number = rank == 0 ? four.x : (rank == 1 ? four.y : (rank == 2 ? four.z : four.w));
        int light = int(number) * 4;
        float4 position = lightTexel(light);
        float3 toLight = position.xyz - world;
        float distance2 = max(dot(toLight, toLight), 1e-4);
        float3 direction = toLight * rsqrt(distance2);
        // Fin progressive à la portée : pas de bord net.
        float fade = saturate(1.0 - distance2 * position.w);
        float facing = dot(normal, direction);
        // Hors de portée ou derrière la surface, la lumière n'apporte rien :
        // le reste n'est ni lu ni calculé. C'est le cas le plus courant.
        if (fade > 0.0 && facing > 0.0)
        {
            float4 forward = lightTexel(light + 2);
            float4 up = lightTexel(light + 3);
            // Lumière à cône : bord adouci sur le dernier cinquième, et
            // texture projetée dans le cône.
            float along = dot(-direction, forward.xyz);
            float cone = forward.w > 0.0 ? smoothstep(up.w, lerp(up.w, 1.0, 0.2), along) : 1.0;
            if (cone > 0.0)
            {
                float4 colorLayer = lightTexel(light + 1);
                float map = floor(colorLayer.w / LAYER_LIMIT);
                float layer = colorLayer.w - map * LAYER_LIMIT;
                // Place dans le cône, de -1 à 1.
                float2 spot = float2(0.0, 0.0);
                if (forward.w > 0.0 && along > 0.0)
                {
                    float3 right = cross(forward.xyz, up.xyz);
                    spot = float2(-dot(direction, right), dot(direction, up.xyz)) * forward.w / along;
                }
                float seen = 1.0;
                if (map > 0.5)
                {
                    float2 place = forward.w > LAMP_WIDE ? spot : lampFold(-direction);
                    seen = lampVisibility(map - 1.0, place, sqrt(distance2), facing);
                }
                if (seen > 0.0)
                {
                    float3 arrived = colorLayer.rgb * (seen * facing * cone * fade * fade / max(distance2, 0.01));
                    if (forward.w > 0.0 && layer > 0.5 && along > 0.0)
                        arrived *= projections.SampleLevel(projectionSampler, float3(spot * 0.5 + 0.5, layer - 1.0), 0.0).rgb;
                    lightSum += arrived;
                    if (MODE >= REFLECT_MEDIUM)
                        lightGloss += arrived * glossLobe<MODE>(normal, view, direction, rough);
                }
            }
        }
    }
    return lightSum;
}

// Sonde de ciel au point `world`, un peu écartée de la surface pour ne pas
// lire celles qui sont derrière. Hors de la grille : ciel dégagé.
float4 skyOpen(float3 world, float3 surface)
{
    float4 clear = float4(0.0, 0.5, 0.0, 1.0);
    if (frame.skyGridSize.w > 0.999)
        return clear;
    float3 place = (world - frame.skyGrid.xyz) * frame.skyGrid.w + surface * 0.5;
    float3 margin = min(place, frame.skyGridSize.xyz - 1.0 - place);
    float inside = saturate(min(margin.x, min(margin.y, margin.z)));
    float4 probe = skyProbes.SampleLevel(projectionSampler, (place + 0.5) / frame.skyGridSize.xyz, 0.0);
    return lerp(clear, float4(probe.xyz * 2.0 - 1.0, probe.w), inside);
}

// Part de l'ambiance reçue dans la direction `toward`.
float skyShare(float4 open, float3 toward)
{
    float seen = saturate((open.w + dot(toward, open.xyz)) / (1.0 + 0.5 * toward.y));
    return lerp(frame.skyGridSize.w, 1.0, seen);
}

// Normale creusée par la texture de relief : X le long de la tangente, Y le
// long de la bitangente (haut de la texture), Z reconstruit.
float3 reliefNormal(VertexOutput input, float3 surface)
{
    float2 slope = reliefs.Sample(reliefSampler, float3(input.uv, round(input.shading.y) - 1.0)).rg * 2.0 - 1.0;
    // Deux couches : ce relief est celui de la couleur de base.
    if (input.second > 0.5)
        slope *= saturate(input.weight);
    float up = sqrt(saturate(1.0 - dot(slope, slope)));
    // Sans l'échelle de l'instance ; nulle si le maillage n'a pas de tangentes.
    float3 tangent = input.tangent.xyz / max(length(input.tangent.xyz), 1e-4);
    float3 bitangent = cross(surface, tangent) * input.tangent.w;
    return normalize(tangent * slope.x + bitangent * slope.y + surface * max(up, 0.05));
}

float4 shade<let MODE : int>(VertexOutput input)
{
    float3 surface = normalize(input.normal);
    float3 normal = surface;
    if (input.shading.y > 0.5)
        normal = reliefNormal(input, surface);
    float diffuse = max(dot(normal, frame.lightDirection.xyz), 0.0);
    if (diffuse > 0.0)
        diffuse *= sunVisibility(input.world, surface);
    // Ambiance : plus claire vers le ciel (+Y), plus sombre vers le sol,
    // assombrie par l'occlusion du matériau.
    float sky = normal.y * 0.5 + 0.5;
    float occlusion = occlusions.Sample(occlusionSampler, float3(input.occlusionUv, round(input.shading.x))).r;
    occlusion = lerp(1.0, occlusion, frame.settings.x);
    float4 open = skyOpen(input.world, surface);
    float ambient = frame.lightColor.w * lerp(0.4, 1.0, sky) * occlusion * skyShare(open, normal);
    float4 texel = baseColors.Sample(baseColorSampler, float3(input.uv, round(input.layer)));
    // Décalques : mêlés à la surface par l'alpha de leur texture, comme
    // dans le jeu. Au loin, un trait plus fin qu'un pixel pâlit au lieu de
    // disparaître (un seuil le coupait), et une tache garde ses bords.
    // Les pixels entièrement transparents ne sont pas dessinés.
    if (input.cutoff > 0.0 && texel.a < input.cutoff)
        discard;
    float3 albedo = texel.rgb;
    // Matériau à deux couches : mélange selon l'alpha des sommets.
    if (input.second > 0.5)
    {
        float3 other = baseColors.Sample(baseColorSampler, float3(input.uv, round(input.second) - 1.0)).rgb;
        albedo = lerp(other, albedo, saturate(input.weight));
    }
    float3 lit;
    if (MODE == REFLECT_OFF)
    {
        float3 light = frame.lightColor.rgb * diffuse + ambient;
        if (frame.lightGridSize.w > 0.5)
            light += mapLights<MODE>(input.world, normal, normal, 1.0);
        lit = input.color * albedo * light;
    }
    else
    {
        float3 own = input.color * albedo;
        // Sans texture de surface : mate, sans reflet.
        float shiny = 0.0;
        float metal = 0.0;
        float reflectance = 0.0;
        float rough = 1.0;
        if (input.shading.z > 0.5)
        {
            float2 surfaceTexel = surfaces.Sample(reliefSampler, float3(input.uv, round(input.shading.z) - 1.0)).rg;
            shiny = 1.0;
            // 0,5 : 4 % de réflectance (plastique, peinture) ; au-delà : métal.
            reflectance = 0.08 * min(surfaceTexel.r, 0.5);
            metal = saturate(surfaceTexel.r * 2.0 - 1.0);
            rough = clamp(1.0 - surfaceTexel.g, 0.12, 1.0);
        }
        float3 view = normalize(frame.eye.xyz - input.world);
        float3 f0 = lerp(float3(reflectance, reflectance, reflectance), own, metal);
        // Un métal n'a pas de couleur diffuse, seulement des reflets teintés.
        float3 matte = own * (1.0 - metal);
        float3 sun = frame.lightColor.rgb * diffuse;
        float3 gloss = float3(0.0, 0.0, 0.0);
        if (diffuse > 0.0)
            gloss = sun * glossLobe<MODE>(normal, view, frame.lightDirection.xyz, rough);
        lit = matte * (sun + ambient);
        if (frame.lightGridSize.w > 0.5)
        {
            float3 lamps = mapLights<MODE>(input.world, normal, view, rough);
            // Niveau simple : les lampes n'ont pas de reflet, un métal garde
            // alors leur part diffuse pour ne pas rester noir à côté d'elles.
            if (MODE == REFLECT_SIMPLE)
                lit += own * lamps;
            else
            {
                lit += matte * lamps;
                gloss += lightGloss;
            }
        }
        // Reflet du ciel et du sol : l'ambiance dans la direction réfléchie,
        // d'autant plus étalée que la surface est rugueuse.
        float3 mirrored = reflect(-view, normal);
        float up = lerp(mirrored.y, normal.y, rough) * 0.5 + 0.5;
        float around = frame.lightColor.w * lerp(0.4, 1.0, up) * occlusion;
        around *= skyShare(open, normalize(lerp(mirrored, normal, rough * 0.99)));
        lit += shiny * (f0 * gloss + ambientReflectance(f0, rough, saturate(dot(normal, view))) * around);
    }
    // L'alpha ne sert qu'aux couches superposées (pipeline avec mélange) ;
    // les surfaces opaques l'ignorent.
    // Vitre : opacité de la table ; décalque découpé : opaque là où il
    // n'est pas découpé ; sinon alpha des sommets (couches superposées).
    // Mélange additif (hologrammes) : couleur non éclairée, ajoutée.
    if (input.additive > 1.5)
        return float4(albedo * input.color, 0.0);
    if (input.additive < 0.5)
        return float4(lit, 1.0);
    float alpha = input.opacity > 0.0 ? input.opacity : (input.cutoff > 0.0 ? texel.a : saturate(input.weight));
    // Alpha prémultiplié (mélange des couches superposées et des vitres).
    return float4(lit * alpha, alpha);
}

[shader("fragment")]
float4 fragmentMain(VertexOutput input) : SV_Target
{
    return shade<REFLECT_OFF>(input);
}

[shader("fragment")]
float4 fragmentSimple(VertexOutput input) : SV_Target
{
    return shade<REFLECT_SIMPLE>(input);
}

[shader("fragment")]
float4 fragmentMedium(VertexOutput input) : SV_Target
{
    return shade<REFLECT_MEDIUM>(input);
}

[shader("fragment")]
float4 fragmentBlinn(VertexOutput input) : SV_Target
{
    return shade<REFLECT_BLINN>(input);
}
