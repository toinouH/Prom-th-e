// SPDX-License-Identifier: MIT
module pose;

// Pose d'un personnage : une matrice par segment ou par os, trois par sommet
// (voir `rig.rs`, `skeleton.rs` et `anim.rs`). Une ligne de texture par
// personnage, trois texels (lignes d'une matrice affine) par matrice.

// Place d'un sommet dans la texture des poses.
public struct PoseWeights
{
    // Premier texel de chaque matrice.
    public int3 columns;
    public int row;
    public float3 weights;
};

// `packed` : rangé par `rig::pack` ; `slot` : numéro du personnage.
public PoseWeights poseWeights(float2 packed, float slot)
{
    // Entiers exacts, transmis sans interpolation : pas d'arrondi à ajouter
    // (au-delà de 2^23, ajouter 0,5 changerait la valeur).
    int matrices = int(packed.x);
    int weights = int(packed.y);
    PoseWeights result;
    result.columns = int3(
        matrices % 1024,
        (matrices / 1024) % 1024,
        matrices / 1048576 + (weights / 65536) * 16) * 3;
    result.row = int(slot + 0.5);
    float first = float(weights % 256) / 255.0;
    float second = float((weights / 256) % 256) / 255.0;
    result.weights = float3(first, second, 1.0 - first - second);
    return result;
}
