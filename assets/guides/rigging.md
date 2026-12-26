---
title: Rigging in Blender
summary: Building an armature, skinning weights, and verifying deformation in Blender
---
# Rigging a Mesh in Blender

1. **Check the mesh first**: Apply Location/Rotation/Scale (`bpy.ops.object.transform_apply(location=False, rotation=True, scale=True)`), make sure the character stands on `Z = 0` facing `-Y`, and verify clean geometry (`get_scene_info(fields=["topology"])`).
2. **Create the Armature**: Add an `ARMATURE` object at the mesh origin, enter `EDIT` mode, and build connected bone chains (pelvis/hips -> spine -> chest -> neck -> head; shoulders -> upper arm -> forearm -> hand; hips -> thigh -> shin -> foot -> toe) using `.L` / `.R` suffixes for symmetry.
3. **Orient bone rolls**: Align bone rolls consistently (`bpy.ops.armature.calculate_roll(type='GLOBAL_POS_Z')` or `ACTIVE`), and ensure only deform bones have `bone.use_deform = True`.
4. **Bind with Automatic Weights**: In `OBJECT` mode, select the mesh then the armature (active), and call `bpy.ops.object.parent_set(type='ARMATURE_AUTO')`.
5. **Verify weights & pose**:
   - Check `get_scene_info(fields=["weights"])` to confirm no vertices are left unweighted.
   - Pose key joints in `POSE` mode (e.g., lift an arm or bend a knee) and inspect with `look(mode="angles", shading="xray", target=[mesh_name])`.
   - Reset pose transforms afterwards: `for pb in rig.pose.bones: pb.matrix_basis.identity()`.
