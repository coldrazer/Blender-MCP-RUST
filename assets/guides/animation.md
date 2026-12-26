---
title: Animation
summary: Keyframing, interpolation, frame ranges, and motion strip inspection
---
# Animation

- Set `scene.frame_start`, `scene.frame_end`, and `scene.render.fps` before keyframing.
- Use `obj.keyframe_insert(data_path=..., frame=...)` and adjust F-curve handle interpolation for smooth motion.
- Inspect animation progress with `look(mode="frames", view="camera")`.
