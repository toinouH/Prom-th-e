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

// Largeur de la texture des lumières (`DATA_WIDTH` de `lighting.rs`).
static const int LIGHT_DATA_WIDTH = 1024;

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
    // de la carte d'ombre (0..1) ; y, w réservés.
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
};

[[vk::binding(0, 0)]] ConstantBuffer<FrameParams> frame;
// Textures de projection des lumières (une couche chacune).
[[vk::binding(1, 0)]] Texture2DArray<float4> projections;
[[vk::binding(2, 0)]] SamplerState projectionSampler;
// Carte d'ombre du soleil (profondeur) et sa comparaison.
[[vk::binding(3, 0)]] Texture2D<float> shadowMap;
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

// Tableau de textures de couleur du lot (groupe 1).
[[vk::binding(0, 1)]] Texture2DArray<float4> baseColors;
[[vk::binding(1, 1)]] SamplerState baseColorSampler;

// Tableau de textures d'occlusion du lot (groupe 2, canal rouge).
[[vk::binding(0, 2)]] Texture2DArray<float4> occlusions;
[[vk::binding(1, 2)]] SamplerState occlusionSampler;

struct VertexInput
{
    [[vk::location(0)]] float3 position : POSITION;
    [[vk::location(1)]] float3 normal : NORMAL;
    [[vk::location(2)]] float3 color : COLOR;
    [[vk::location(3)]] float2 uv : TEXCOORD0;
    // Alpha de la couleur de sommets : poids d'une couche superposée.
    [[vk::location(9)]] float weight : WEIGHT;
    // Second jeu de coordonnées (occlusion de certains matériaux).
    [[vk::location(12)]] float2 uv1 : TEXCOORD1;
    // Par instance : matrice modèle en colonnes (sans échelle non uniforme),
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
    // de coordonnées ; z, w réservés.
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
    nointerpolation float occlusion : OCCLUSION;
    float weight : WEIGHT;
};

[shader("vertex")]
VertexOutput vertexMain(VertexInput input)
{
    VertexOutput output;
    float4 world = input.modelCol0 * input.position.x
        + input.modelCol1 * input.position.y
        + input.modelCol2 * input.position.z
        + input.modelCol3;
    output.normal = input.modelCol0.xyz * input.normal.x
        + input.modelCol1.xyz * input.normal.y
        + input.modelCol2.xyz * input.normal.z;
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
    output.color = input.color * input.material.rgb;
    output.uv = input.uv;
    output.occlusionUv = input.shading.y > 0.5 ? input.uv1 : input.uv;
    output.layer = input.material.a;
    output.cutoff = input.options.x;
    output.second = input.options.z;
    output.opacity = input.options.y;
    output.additive = input.options.w;
    output.occlusion = input.shading.x;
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

// Quatre comparaisons autour du point (bords adoucis), dans le quart de la
// carte d'ombre réservé à la zone.
float shadowTaps(float2 tile, float3 place)
{
    float2 uv = (float2(place.x * 0.5 + 0.5, 0.5 - place.y * 0.5) + tile) * 0.5;
    float depth = saturate(place.z);
    float texel = frame.settings.z;
    float sum = shadowMap.SampleCmpLevelZero(shadowSampler, uv + float2(-0.5, -0.5) * texel, depth)
        + shadowMap.SampleCmpLevelZero(shadowSampler, uv + float2(0.5, -0.5) * texel, depth)
        + shadowMap.SampleCmpLevelZero(shadowSampler, uv + float2(-0.5, 0.5) * texel, depth)
        + shadowMap.SampleCmpLevelZero(shadowSampler, uv + float2(0.5, 0.5) * texel, depth);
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
    float2 nearTile = float2(1.0, 1.0);
    float2 nextTile = float2(1.0, 1.0);
    float beyond = 1.0;
    if (shadowEdge(p0) < 0.95)
    {
        near = p0;
        nearTile = float2(0.0, 0.0);
        next = p1;
        nextTile = float2(1.0, 0.0);
        beyond = 0.0;
    }
    else if (shadowEdge(p1) < 0.95)
    {
        near = p1;
        nearTile = float2(1.0, 0.0);
        next = p2;
        nextTile = float2(0.0, 1.0);
        beyond = 0.0;
    }
    else if (shadowEdge(p2) < 0.95)
    {
        near = p2;
        nearTile = float2(0.0, 1.0);
        beyond = 0.0;
    }
    float edge = shadowEdge(near);
    if (edge >= 0.95)
        return 1.0;
    float visible = shadowTaps(nearTile, near);
    float blend = smoothstep(0.8, 0.95, edge);
    float other = beyond > 0.5 ? 1.0 : shadowTaps(nextTile, next);
    return lerp(visible, other, blend);
}

// Somme des lumières de la carte, en variable globale plutôt que locale :
// la traduction GLSL de naga calculait l'apport d'une lumière locale à la
// boucle après avoir avancé son indice (celui de la lumière suivante lu,
// somme vide sous OpenGL). Pas de `break` ni de `continue` non plus : avec
// eux, la somme était vide sous Vulkan (essais de décembre 2026).
static float3 lightSum;

float4 lightTexel(int index)
{
    return lightData.Load(int3(index % LIGHT_DATA_WIDTH, index / LIGHT_DATA_WIDTH, 0));
}

// Lumières de la carte reçues par `world` : toutes celles dont la portée
// touche la case du point, où que soit la caméra.
float3 mapLights(float3 world, float3 normal)
{
    lightSum = float3(0.0, 0.0, 0.0);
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
        float4 colorLayer = lightTexel(light + 1);
        float4 forward = lightTexel(light + 2);
        float4 up = lightTexel(light + 3);
        float3 toLight = position.xyz - world;
        float distance2 = max(dot(toLight, toLight), 1e-4);
        // Fin progressive à la portée : pas de bord net.
        float fade = saturate(1.0 - distance2 * position.w);
        float attenuation = fade * fade / max(distance2, 0.01);
        float3 direction = toLight * rsqrt(distance2);
        float facing = max(dot(normal, direction), 0.0);
        float3 received = colorLayer.rgb * (facing * attenuation);
        // Lumière à cône : bord adouci sur le dernier cinquième, et texture
        // projetée dans le cône.
        float along = dot(-direction, forward.xyz);
        float cone = forward.w > 0.0 ? smoothstep(up.w, lerp(up.w, 1.0, 0.2), along) : 1.0;
        float3 projected = float3(1.0, 1.0, 1.0);
        if (forward.w > 0.0 && colorLayer.w > 0.5 && along > 0.0)
        {
            float3 right = cross(forward.xyz, up.xyz);
            float3 local = -direction / along;
            float2 uv = float2(dot(local, right), -dot(local, up.xyz)) * forward.w * 0.5 + 0.5;
            projected = projections.SampleLevel(projectionSampler, float3(uv, colorLayer.w - 1.0), 0.0).rgb;
        }
        lightSum += received * cone * projected;
    }
    return lightSum;
}

[shader("fragment")]
float4 fragmentMain(VertexOutput input) : SV_Target
{
    float3 normal = normalize(input.normal);
    float diffuse = max(dot(normal, frame.lightDirection.xyz), 0.0);
    if (diffuse > 0.0)
        diffuse *= sunVisibility(input.world, normal);
    // Ambiance : plus claire vers le ciel (+Y), plus sombre vers le sol,
    // assombrie par l'occlusion du matériau.
    float sky = normal.y * 0.5 + 0.5;
    float occlusion = occlusions.Sample(occlusionSampler, float3(input.occlusionUv, round(input.occlusion))).r;
    occlusion = lerp(1.0, occlusion, frame.settings.x);
    float ambient = frame.lightColor.w * lerp(0.4, 1.0, sky) * occlusion;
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
    float3 light = frame.lightColor.rgb * diffuse + ambient;
    if (frame.lightGridSize.w > 0.5)
        light += mapLights(input.world, normal);
    float3 lit = input.color * albedo * light;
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
