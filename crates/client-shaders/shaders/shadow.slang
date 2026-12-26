// SPDX-License-Identifier: MIT
// Carte d'ombre du soleil : profondeur seule des surfaces opaques, vues
// depuis le soleil. Mêmes tampons de sommets et d'instances que
// `model.slang` (seuls la position et la matrice modèle servent).

import pose;

struct ShadowParams
{
    // Vue-projection du soleil, en colonnes.
    float4 viewProjCol0;
    float4 viewProjCol1;
    float4 viewProjCol2;
    float4 viewProjCol3;
};

[[vk::binding(0, 0)]] ConstantBuffer<ShadowParams> sun;
// Poses des personnages animés : une ligne par personnage.
[[vk::binding(1, 0)]] Texture2D<float4> poses;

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
    [[vk::location(4)]] float4 modelCol0 : MODEL0;
    [[vk::location(5)]] float4 modelCol1 : MODEL1;
    [[vk::location(6)]] float4 modelCol2 : MODEL2;
    [[vk::location(7)]] float4 modelCol3 : MODEL3;
    // Matrices et poids d'un personnage animé.
    [[vk::location(12)]] float2 uv1 : TEXCOORD1;
};

[shader("vertex")]
float4 vertexMain(VertexInput input) : SV_Position
{
    float3 position = input.position;
    // Personnage animé : numéro de sa pose + 1.
    if (input.modelCol0.w > 0.5)
    {
        PoseWeights p = poseWeights(input.uv1, input.modelCol0.w - 1.0);
        float4 row0 = poseRow(p, 0);
        float4 row1 = poseRow(p, 1);
        float4 row2 = poseRow(p, 2);
        float4 at = float4(position, 1.0);
        position = float3(dot(row0, at), dot(row1, at), dot(row2, at));
    }
    float4 world = float4(input.modelCol0.xyz * position.x
        + input.modelCol1.xyz * position.y
        + input.modelCol2.xyz * position.z
        + input.modelCol3.xyz, 1.0);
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
