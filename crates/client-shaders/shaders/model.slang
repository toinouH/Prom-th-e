// SPDX-License-Identifier: MIT
// Modèle de héros ou de carte : couleur de base = couleur du sommet ×
// couleur de l'instance × texture de couleur, puis lumière directionnelle et
// ambiance hémisphérique.
//
// Les textures de couleur sont rangées dans des tableaux (une catégorie par
// format et taille) : chaque instance donne la couche à lire dans le tableau
// lié pour son lot. Une partie sans texture lit une couche blanche.

struct FrameParams
{
    // Matrice vue-projection en colonnes : on évite toute question de
    // disposition des matrices entre Slang, naga et les backends.
    float4 viewProjCol0;
    float4 viewProjCol1;
    float4 viewProjCol2;
    float4 viewProjCol3;
    // Direction vers la lumière (xyz, normalisée) ; w = relèvement de
    // l'alpha des décalques par niveau de mipmap.
    float4 lightDirection;
    // Couleur de la lumière (rgb) ; w = intensité de l'ambiance.
    float4 lightColor;
};

ConstantBuffer<FrameParams> frame;

// Tableau de textures de couleur du lot (groupe 1).
[[vk::binding(0, 1)]] Texture2DArray<float4> baseColors;
[[vk::binding(1, 1)]] SamplerState baseColorSampler;

struct VertexInput
{
    [[vk::location(0)]] float3 position : POSITION;
    [[vk::location(1)]] float3 normal : NORMAL;
    [[vk::location(2)]] float3 color : COLOR;
    [[vk::location(3)]] float2 uv : TEXCOORD0;
    // Alpha de la couleur de sommets : poids d'une couche superposée.
    [[vk::location(9)]] float weight : WEIGHT;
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
};

struct VertexOutput
{
    float4 position : SV_Position;
    float3 normal : NORMAL;
    float3 color : COLOR;
    float2 uv : TEXCOORD0;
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
    output.position = frame.viewProjCol0 * world.x
        + frame.viewProjCol1 * world.y
        + frame.viewProjCol2 * world.z
        + frame.viewProjCol3 * world.w;
    output.normal = input.modelCol0.xyz * input.normal.x
        + input.modelCol1.xyz * input.normal.y
        + input.modelCol2.xyz * input.normal.z;
    output.color = input.color * input.material.rgb;
    output.uv = input.uv;
    output.layer = input.material.a;
    output.cutoff = input.options.x;
    output.second = input.options.z;
    output.opacity = input.options.y;
    output.additive = input.options.w;
    output.weight = input.weight;
    return output;
}

[shader("fragment")]
float4 fragmentMain(VertexOutput input) : SV_Target
{
    float3 normal = normalize(input.normal);
    float diffuse = max(dot(normal, frame.lightDirection.xyz), 0.0);
    // Ambiance : plus claire vers le ciel (+Y), plus sombre vers le sol.
    float sky = normal.y * 0.5 + 0.5;
    float ambient = frame.lightColor.w * lerp(0.4, 1.0, sky);
    float4 texel = baseColors.Sample(baseColorSampler, float3(input.uv, round(input.layer)));
    // Décalques : les pixels hors du masque ne sont pas dessinés. Plus le
    // niveau de mipmap lu est réduit, plus la moyenne y a dilué les détails
    // fins : l'alpha est relevé par niveau (alpha-test anti-crénelé de Ben
    // Golus ; 0,35 par défaut, réglé en jeu, F2 / F3), sans les épaissir comme un
    // maximum.
    // Dérivées hors de toute condition (contrôle de flux uniforme exigé).
    uint width, height, layers;
    baseColors.GetDimensions(width, height, layers);
    float2 texels = input.uv * float2(width, height);
    float2 dx = ddx(texels);
    float2 dy = ddy(texels);
    // Niveau lu par un filtrage anisotrope (jusqu'à 8 échantillons) : le
    // grand axe divisé par le nombre d'échantillons, pas le grand axe seul,
    // sinon les traits vus en biais seraient trop relevés et déformés.
    float major = sqrt(max(max(dot(dx, dx), dot(dy, dy)), 1e-8));
    float minor = sqrt(max(min(dot(dx, dx), dot(dy, dy)), 1e-8));
    float samples = min(ceil(major / minor), 8.0);
    float lod = log2(major / samples);
    if (input.cutoff > 0.0 && texel.a * (1.0 + max(lod, 0.0) * frame.lightDirection.w) < input.cutoff)
        discard;
    float3 albedo = texel.rgb;
    // Matériau à deux couches : mélange selon l'alpha des sommets.
    if (input.second > 0.5)
    {
        float3 other = baseColors.Sample(baseColorSampler, float3(input.uv, round(input.second) - 1.0)).rgb;
        albedo = lerp(other, albedo, saturate(input.weight));
    }
    float3 lit = input.color * albedo * (frame.lightColor.rgb * diffuse + ambient);
    // L'alpha ne sert qu'aux couches superposées (pipeline avec mélange) ;
    // les surfaces opaques l'ignorent.
    // Vitre : opacité de la table ; décalque découpé : opaque là où il
    // n'est pas découpé ; sinon alpha des sommets (couches superposées).
    // Mélange additif (hologrammes) : couleur non éclairée, ajoutée.
    if (input.additive > 1.5)
        return float4(albedo * input.color, 0.0);
    if (input.additive < 0.5)
        return float4(lit, 1.0);
    float alpha = input.opacity > 0.0 ? input.opacity : (input.cutoff > 0.0 ? 1.0 : saturate(input.weight));
    // Alpha prémultiplié (mélange des couches superposées et des vitres).
    return float4(lit * alpha, alpha);
}
