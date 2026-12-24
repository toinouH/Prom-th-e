// SPDX-License-Identifier: MIT
// Carte d'ombre du soleil : profondeur seule des surfaces opaques, vues
// depuis le soleil. Mêmes tampons de sommets et d'instances que
// `model.slang` (seuls la position et la matrice modèle servent).

struct ShadowParams
{
    // Vue-projection du soleil, en colonnes.
    float4 viewProjCol0;
    float4 viewProjCol1;
    float4 viewProjCol2;
    float4 viewProjCol3;
};

[[vk::binding(0, 0)]] ConstantBuffer<ShadowParams> sun;

struct VertexInput
{
    [[vk::location(0)]] float3 position : POSITION;
    [[vk::location(4)]] float4 modelCol0 : MODEL0;
    [[vk::location(5)]] float4 modelCol1 : MODEL1;
    [[vk::location(6)]] float4 modelCol2 : MODEL2;
    [[vk::location(7)]] float4 modelCol3 : MODEL3;
};

[shader("vertex")]
float4 vertexMain(VertexInput input) : SV_Position
{
    float4 world = input.modelCol0 * input.position.x
        + input.modelCol1 * input.position.y
        + input.modelCol2 * input.position.z
        + input.modelCol3;
    float4 place = sun.viewProjCol0 * world.x
        + sun.viewProjCol1 * world.y
        + sun.viewProjCol2 * world.z
        + sun.viewProjCol3 * world.w;
    // Un obstacle plus près du soleil que la zone (voûte, montagne) ombre
    // quand même : ramené sur son bord au lieu d'être coupé. Sinon une petite
    // zone l'oublierait et une grande non, avec une limite visible.
    place.z = max(place.z, 0.0);
    return place;
}
