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
// Poses des personnages animés.
[[vk::binding(1, 0)]] ConstantBuffer<PoseParams> pose;

struct VertexInput
{
    [[vk::location(0)]] float3 position : POSITION;
    [[vk::location(4)]] float4 modelCol0 : MODEL0;
    [[vk::location(5)]] float4 modelCol1 : MODEL1;
    [[vk::location(6)]] float4 modelCol2 : MODEL2;
    [[vk::location(7)]] float4 modelCol3 : MODEL3;
    // Segments et poids d'un personnage animé.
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
        float4 row0 = pose.rows[p.rows.x] * p.weights.x
            + pose.rows[p.rows.y] * p.weights.y
            + pose.rows[p.rows.z] * p.weights.z;
        float4 row1 = pose.rows[p.rows.x + 1] * p.weights.x
            + pose.rows[p.rows.y + 1] * p.weights.y
            + pose.rows[p.rows.z + 1] * p.weights.z;
        float4 row2 = pose.rows[p.rows.x + 2] * p.weights.x
            + pose.rows[p.rows.y + 2] * p.weights.y
            + pose.rows[p.rows.z + 2] * p.weights.z;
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
