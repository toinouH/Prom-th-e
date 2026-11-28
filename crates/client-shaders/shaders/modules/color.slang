// SPDX-License-Identifier: MIT
// Module importable (`import color;`) : il n'est jamais compilé seul.
module color;

// Applique une teinte rgb à une couleur ; la composante w de la teinte est ignorée.
public float3 applyTint(float3 color, float4 tint)
{
    return color * tint.rgb;
}
