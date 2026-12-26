---
title: Materials & Shading
summary: PBR node workflows, localized node lookups, and texture tiling
---
# Materials & Shading

- Always locate shader nodes by `node.type` (e.g. `BSDF_PRINCIPLED`), never by localized names.
- Drive color, roughness, metallic, and normal maps through node sockets; `material.diffuse_color` affects Solid viewport only.
- Scale UV mapping nodes using real-world texture dimensions to prevent visible tiling.
