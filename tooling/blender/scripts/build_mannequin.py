# SPDX-License-Identifier: GPL-3.0-or-later
"""Construit le mannequin de test de Prométhée et l'exporte en glTF binaire.

Personnage original et volontairement abstrait (sans visage, sans costume) :
il sert à tester la chaîne d'assets et le rendu, pas à ressembler à quoi que
ce soit. Le modèle produit est placé sous CC0 (voir assets/test/README.md).

Usage, avec Blender installé ou le module Python `bpy` :

    blender --background --python tooling/blender/scripts/build_mannequin.py -- <sortie.glb>
    python3 tooling/blender/scripts/build_mannequin.py <sortie.glb>

Contenu : un maillage unique (pièces rigides), un squelette de 14 os, deux
matériaux (corps texturé, articulations unies), une texture de repérage UV
générée, et une animation de marche en boucle d'une seconde.
"""

import math
import sys

import bpy  # en premier : rend `bmesh` et `mathutils` importables avec le module bpy
import bmesh
from mathutils import Matrix, Vector

FPS = 30
WALK_FRAMES = 30  # une seconde par cycle

BODY_COLOR = (0.55, 0.60, 0.68, 1.0)
GRID_COLOR = (0.30, 0.34, 0.42, 1.0)
JOINT_COLOR = (0.95, 0.55, 0.15, 1.0)

# Os : nom, parent, tête, queue (mètres, Z vers le haut, personnage face à -Y).
BONES = [
    ("hips", None, (0, 0, 0.95), (0, 0, 1.08)),
    ("spine", "hips", (0, 0, 1.08), (0, 0, 1.30)),
    ("chest", "spine", (0, 0, 1.30), (0, 0, 1.50)),
    ("neck", "chest", (0, 0, 1.50), (0, 0, 1.58)),
    ("head", "neck", (0, 0, 1.58), (0, 0, 1.80)),
    ("upper_arm.L", "chest", (0.20, 0, 1.46), (0.20, 0, 1.18)),
    ("lower_arm.L", "upper_arm.L", (0.20, 0, 1.18), (0.20, 0, 0.92)),
    ("upper_arm.R", "chest", (-0.20, 0, 1.46), (-0.20, 0, 1.18)),
    ("lower_arm.R", "upper_arm.R", (-0.20, 0, 1.18), (-0.20, 0, 0.92)),
    ("upper_leg.L", "hips", (0.10, 0, 0.95), (0.10, 0, 0.52)),
    ("lower_leg.L", "upper_leg.L", (0.10, 0, 0.52), (0.10, 0, 0.08)),
    ("upper_leg.R", "hips", (-0.10, 0, 0.95), (-0.10, 0, 0.52)),
    ("lower_leg.R", "upper_leg.R", (-0.10, 0, 0.52), (-0.10, 0, 0.08)),
    ("foot.L", "lower_leg.L", (0.10, 0, 0.08), (0.10, -0.14, 0.03)),
]
# Pied droit ajouté à part pour garder la liste lisible.
BONES.append(("foot.R", "lower_leg.R", (-0.10, 0, 0.08), (-0.10, -0.14, 0.03)))


def reset_scene():
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene
    scene.render.fps = FPS
    scene.frame_start = 1
    scene.frame_end = WALK_FRAMES + 1


def make_grid_image():
    """Texture 64x64 de repérage UV : damier discret sur la couleur du corps."""
    size = 64
    image = bpy.data.images.new("mannequin_grid", width=size, height=size, alpha=False)
    pixels = []
    for y in range(size):
        for x in range(size):
            line = x % 16 == 0 or y % 16 == 0
            pixels.extend(GRID_COLOR if line else BODY_COLOR)
    image.pixels = pixels
    image.pack()
    return image


def make_material(name, color, image=None):
    material = bpy.data.materials.new(name)  # nœuds activés par défaut depuis Blender 5
    nodes = material.node_tree.nodes
    bsdf = nodes.get("Principled BSDF")
    bsdf.inputs["Base Color"].default_value = color
    bsdf.inputs["Roughness"].default_value = 0.6
    bsdf.inputs["Metallic"].default_value = 0.0
    if image is not None:
        texture = nodes.new("ShaderNodeTexImage")
        texture.image = image
        material.node_tree.links.new(texture.outputs["Color"], bsdf.inputs["Base Color"])
    return material


def capsule(bm, start, end, radius, segments=12):
    """Cylindre fermé par deux sphères, de `start` à `end`. Renvoie ses sommets."""
    start, end = Vector(start), Vector(end)
    axis = end - start
    length = axis.length
    rotation = axis.to_track_quat("Z", "Y").to_matrix().to_4x4()
    center = Matrix.Translation((start + end) / 2)
    created = bmesh.ops.create_cone(
        bm,
        cap_ends=True,
        segments=segments,
        radius1=radius,
        radius2=radius,
        depth=length,
        matrix=center @ rotation,
        calc_uvs=True,
    )["verts"]
    for point in (start, end):
        created += bmesh.ops.create_uvsphere(
            bm,
            u_segments=segments,
            v_segments=8,
            radius=radius,
            matrix=Matrix.Translation(point),
            calc_uvs=True,
        )["verts"]
    return created


def sphere(bm, center, radius, segments=16):
    return bmesh.ops.create_uvsphere(
        bm,
        u_segments=segments,
        v_segments=segments // 2,
        radius=radius,
        matrix=Matrix.Translation(center),
        calc_uvs=True,
    )["verts"]


def box(bm, center, size):
    matrix = Matrix.Translation(center) @ Matrix.Diagonal((*size, 1.0))
    return bmesh.ops.create_cube(bm, size=1.0, matrix=matrix, calc_uvs=True)["verts"]


def build_mesh(body_material, joint_material):
    """Pièces rigides, chacune liée à un os ; matériau 0 = corps, 1 = articulations."""
    bm = bmesh.new()
    uv_layer = bm.loops.layers.uv.verify()
    parts = []  # (sommets, os, indice de matériau)

    parts.append((box(bm, (0, 0, 1.02), (0.30, 0.18, 0.16)), "hips", 0))
    parts.append((box(bm, (0, 0, 1.20), (0.28, 0.16, 0.22)), "spine", 0))
    parts.append((box(bm, (0, 0, 1.40), (0.38, 0.20, 0.22)), "chest", 0))
    parts.append((capsule(bm, (0, 0, 1.51), (0, 0, 1.57), 0.045), "neck", 1))
    parts.append((sphere(bm, (0, 0, 1.69), 0.11), "head", 0))
    # Bandeau sans détail à la place d'un visage, pour lire l'orientation.
    parts.append((box(bm, (0, -0.085, 1.70), (0.16, 0.05, 0.04)), "head", 1))

    for side, x in (("L", 0.20), ("R", -0.20)):
        parts.append((sphere(bm, (x, 0, 1.46), 0.06), f"upper_arm.{side}", 1))
        parts.append((capsule(bm, (x, 0, 1.42), (x, 0, 1.20), 0.05), f"upper_arm.{side}", 0))
        parts.append((sphere(bm, (x, 0, 1.18), 0.045), f"lower_arm.{side}", 1))
        parts.append((capsule(bm, (x, 0, 1.16), (x, 0, 0.96), 0.042), f"lower_arm.{side}", 0))

    for side, x in (("L", 0.10), ("R", -0.10)):
        parts.append((capsule(bm, (x, 0, 0.90), (x, 0, 0.55), 0.07), f"upper_leg.{side}", 0))
        parts.append((sphere(bm, (x, 0, 0.52), 0.06), f"lower_leg.{side}", 1))
        parts.append((capsule(bm, (x, 0, 0.49), (x, 0, 0.12), 0.055), f"lower_leg.{side}", 0))
        parts.append((box(bm, (x, -0.05, 0.04), (0.10, 0.24, 0.08)), f"foot.{side}", 1))

    # Matériaux par face, d'après la pièce de leurs sommets.
    vert_part = {}
    for index, (verts, _, _) in enumerate(parts):
        for vert in verts:
            vert_part[vert] = index
    for face in bm.faces:
        face.material_index = parts[vert_part[face.verts[0]]][2]
    bm.verts.index_update()

    mesh = bpy.data.meshes.new("mannequin")
    bm.to_mesh(mesh)
    groups = {}
    for index, vert in enumerate(bm.verts):
        groups.setdefault(parts[vert_part[vert]][1], []).append(index)
    bm.free()
    del uv_layer

    mesh.materials.append(body_material)
    mesh.materials.append(joint_material)
    for polygon in mesh.polygons:
        polygon.use_smooth = True

    obj = bpy.data.objects.new("mannequin", mesh)
    bpy.context.scene.collection.objects.link(obj)
    for bone, indices in groups.items():
        group = obj.vertex_groups.new(name=bone)
        group.add(indices, 1.0, "REPLACE")
    return obj


def build_armature():
    data = bpy.data.armatures.new("mannequin_rig")
    rig = bpy.data.objects.new("mannequin_rig", data)
    bpy.context.scene.collection.objects.link(rig)
    bpy.context.view_layer.objects.active = rig
    bpy.ops.object.mode_set(mode="EDIT")
    for name, parent, head, tail in BONES:
        bone = data.edit_bones.new(name)
        bone.head = head
        bone.tail = tail
        if parent:
            bone.parent = data.edit_bones[parent]
            bone.use_connect = False
    bpy.ops.object.mode_set(mode="OBJECT")
    return rig


def animate_walk(rig):
    """Cycle de marche simple : jambes et bras en opposition, léger balancement."""
    rig.animation_data_create()
    action = bpy.data.actions.new("walk")
    rig.animation_data.action = action
    pose = rig.pose.bones
    for bone in pose:
        bone.rotation_mode = "XYZ"

    for frame in range(0, WALK_FRAMES + 1, 3):
        phase = 2 * math.pi * frame / WALK_FRAMES
        swing = math.sin(phase)
        angles = {
            "upper_leg.L": (0.45 * swing, 0, 0),
            "upper_leg.R": (-0.45 * swing, 0, 0),
            "lower_leg.L": (-0.5 * max(0.0, -swing), 0, 0),
            "lower_leg.R": (-0.5 * max(0.0, swing), 0, 0),
            "upper_arm.L": (-0.35 * swing, 0, 0),
            "upper_arm.R": (0.35 * swing, 0, 0),
            "lower_arm.L": (0.25, 0, 0),
            "lower_arm.R": (0.25, 0, 0),
            "spine": (0, 0, 0.06 * swing),
        }
        for name, rotation in angles.items():
            bone = pose[name]
            bone.rotation_euler = rotation
            bone.keyframe_insert("rotation_euler", frame=frame + 1)
        hips = pose["hips"]
        hips.location = (0, abs(math.cos(phase)) * 0.03, 0)
        hips.keyframe_insert("location", frame=frame + 1)


def main(output):
    reset_scene()
    image = make_grid_image()
    body = make_material("mannequin_body", BODY_COLOR, image)
    joints = make_material("mannequin_joints", JOINT_COLOR)
    mesh = build_mesh(body, joints)
    rig = build_armature()
    mesh.parent = rig
    modifier = mesh.modifiers.new("rig", "ARMATURE")
    modifier.object = rig
    animate_walk(rig)

    bpy.ops.object.select_all(action="SELECT")
    bpy.ops.export_scene.gltf(
        filepath=output,
        export_format="GLB",
        export_yup=True,
        export_apply=False,
        export_animations=True,
        export_skins=True,
        export_materials="EXPORT",
        export_image_format="AUTO",
    )
    print(f"mannequin exporté : {output}")


if __name__ == "__main__":
    args = sys.argv[sys.argv.index("--") + 1 :] if "--" in sys.argv else sys.argv[1:]
    if len(args) != 1:
        sys.exit("usage : build_mannequin.py <sortie.glb>")
    main(args[0])
