---
title: Retopology
summary: Clean quad topology, modifiers, and manifold mesh verification
---
# Retopology

- Aim for all-quad deformation loops around joints and silhouettes, minimizing N-gons and non-manifold edges.
- Use `get_scene_info(fields=["topology"])` and `look(mode="angles", shading="wireframe")` to inspect edge flow.
