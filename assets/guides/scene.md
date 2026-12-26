---
title: Scene Composition
summary: Scale, grounding, lighting, and camera framing guidelines
---
# Scene Composition

- Work in real-world metres (`1 unit = 1m`) with ground at `Z = 0`.
- Verify every imported/generated object's `world_bounding_box` so nothing floats or sinks.
- Frame shots through an explicit camera and verify with `look(mode="camera")` and `look(mode="angles")`.
