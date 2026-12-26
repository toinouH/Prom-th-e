// SPDX-License-Identifier: MIT
// Pose d'un personnage : 16 segments rigides, trois par sommet
// (voir `rig.rs` et `anim.rs`).

module pose;

// Personnages animés au plus : 16 Ko, la taille de tampon garantie partout.
public static const int MAX_POSES = 20;
public static const int POSE_ROWS = MAX_POSES * 48;

public struct PoseParams
{
    // Trois lignes d'une matrice affine par segment.
    public float4 rows[POSE_ROWS];
};

// Segments et poids d'un sommet, rangés par `rig::pack`.
public struct PoseWeights
{
    public int3 rows;
    public float3 weights;
};

// `slot` : numéro du personnage.
public PoseWeights poseWeights(float2 packed, float slot)
{
    int segments = int(packed.x + 0.5);
    int weights = int(packed.y + 0.5);
    int base = int(slot + 0.5) * 48;
    PoseWeights result;
    result.rows = int3(segments % 16, (segments / 16) % 16, segments / 256) * 3 + base;
    float first = float(weights % 256) / 255.0;
    float second = float(weights / 256) / 255.0;
    result.weights = float3(first, second, 1.0 - first - second);
    return result;
}
