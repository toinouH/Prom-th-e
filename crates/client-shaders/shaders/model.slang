// SPDX-License-Identifier: MIT
// Modèle de héros ou de map : couleur de base par sommet, lumière directionnelle
// et ambiance hémisphérique. Pas encore de textures (matériaux provisoires).

struct FrameParams
{
    // Matrice vue-projection en colonnes : on évite toute question de
    // disposition des matrices entre Slang, naga et les backends.
    float4 viewProjCol0;
    float4 viewProjCol1;
    float4 viewProjCol2;
    float4 viewProjCol3;
    // Direction vers la lumière (xyz, normalisée) ; w inutilisé.
    float4 lightDirection;
    // Couleur de la lumière (rgb) ; w = intensité de l'ambiance.
    float4 lightColor;
};

ConstantBuffer<FrameParams> frame;

struct VertexInput
{
    [[vk::location(0)]] float3 position : POSITION;
    [[vk::location(1)]] float3 normal : NORMAL;
    [[vk::location(2)]] float3 color : COLOR;
};

struct VertexOutput
{
    float4 position : SV_Position;
    float3 normal : NORMAL;
    float3 color : COLOR;
};

[shader("vertex")]
VertexOutput vertexMain(VertexInput input)
{
    VertexOutput output;
    output.position = frame.viewProjCol0 * input.position.x
        + frame.viewProjCol1 * input.position.y
        + frame.viewProjCol2 * input.position.z
        + frame.viewProjCol3;
    output.normal = input.normal;
    output.color = input.color;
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
    float3 lit = input.color * (frame.lightColor.rgb * diffuse + ambient);
    return float4(lit, 1.0);
}
