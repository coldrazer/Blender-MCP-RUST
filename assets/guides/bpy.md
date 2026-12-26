---
title: Blender Python (bpy) Best Practices
summary: Version-safe bpy patterns, enum inspection, and data management
---
# Blender Python (bpy) Best Practices

- Prefer `bpy.data` / `bmesh` APIs over context-sensitive `bpy.ops` when building geometry or materials.
- Inspect enum items via `bl_rna.properties[...].enum_items` rather than hardcoding version-specific identifiers.
- Keep scripts idempotent and print concise verification output.
