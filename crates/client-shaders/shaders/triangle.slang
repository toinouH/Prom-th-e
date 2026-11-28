// SPDX-License-Identifier: MIT
// Triangle de démonstration : il sert à valider toute la chaîne
// Slang -> SPIR-V -> naga -> (WGSL, HLSL, MSL, GLSL) à chaque build.

import color;

struct FrameParams
{
    // Teinte appliquée à toute la frame (rgb) ; w inutilisé, garde l'alignement std140.
    float4 tint;
};

ConstantBuffer<FrameParams> frame;

struct VertexOutput
{
    float4 position : SV_Position;
    float3 color : COLOR0;
};

static const float2 kPositions[3] = {
    float2(0.0, 0.5),
    float2(-0.5, -0.5),
    float2(0.5, -0.5),
};

static const float3 kColors[3] = {
    float3(1.0, 0.0, 0.0),
    float3(0.0, 1.0, 0.0),
    float3(0.0, 0.0, 1.0),
};

// SV_VulkanVertexID et non SV_VertexID : ce dernier soustrait le base vertex
// (sémantique HLSL), ce qui exige la capacité SPIR-V DrawParameters que naga,
// donc wgpu, refuse.
[shader("vertex")]
VertexOutput vertexMain(uint vertexId : SV_VulkanVertexID)
{
    VertexOutput output;
    output.position = float4(kPositions[vertexId], 0.0, 1.0);
    output.color = kColors[vertexId];
    return output;
}

[shader("fragment")]
float4 fragmentMain(VertexOutput input) : SV_Target
{
    return float4(applyTint(input.color, frame.tint), 1.0);
}
