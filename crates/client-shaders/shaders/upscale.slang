// SPDX-License-Identifier: MIT
// Agrandit l'image du jeu, dessinée en petit, à la taille de la fenêtre
// (interpolation bilinéaire de l'échantillonneur).

[[vk::binding(0, 0)]] Texture2D<float4> smallImage;
[[vk::binding(1, 0)]] SamplerState smallSampler;

struct VertexOutput
{
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

// Un seul triangle, plus grand que l'écran.
[shader("vertex")]
VertexOutput vertexMain(uint vertexId : SV_VulkanVertexID)
{
    float2 corner = float2(vertexId == 1 ? 3.0 : -1.0, vertexId == 2 ? 3.0 : -1.0);
    VertexOutput output;
    output.position = float4(corner, 0.0, 1.0);
    output.uv = float2(corner.x * 0.5 + 0.5, 0.5 - corner.y * 0.5);
    return output;
}

[shader("fragment")]
float4 fragmentMain(VertexOutput input) : SV_Target
{
    return smallImage.SampleLevel(smallSampler, input.uv, 0.0);
}
